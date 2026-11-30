using System.Net;
using System.Net.Http.Headers;
using System.Runtime.InteropServices;
using System.Text.Json;
using AgentProxyHub.Core.Models;

namespace AgentProxyHub.Core.Telemetry;

/// <summary>
/// 多平台只读独立出口实时配额客户端（GitHub Copilot / Cursor）：
/// - 全部默认关闭，需用户在「配额规则与预算」中显式开启
/// - 严格只读加载本机登录凭据，绝不落盘、绝不打印至日志
/// - 强制经由对应席位独立代理端口（127.0.0.1:LocalPort）请求，杜绝本机 IP 串线
/// - 内置 ≥5 分钟轮询缓存与 HTTP 429 指数退避冷却
/// </summary>
public sealed class MultiPlatformQuotaClient
{
    private readonly object _lock = new();
    private readonly SemaphoreSlim _gate = new(1, 1);
    private readonly Dictionary<string, LiveQuotaSnapshot> _cache = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, DateTimeOffset> _lastAttempt = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, DateTimeOffset> _cooldownUntil = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, int> _consecutive429 = new(StringComparer.OrdinalIgnoreCase);

    public IReadOnlyDictionary<string, LiveQuotaSnapshot> GetCachedSnapshots()
    {
        lock (_lock) return new Dictionary<string, LiveQuotaSnapshot>(_cache, StringComparer.OrdinalIgnoreCase);
    }

    public async Task<bool> RefreshAsync(HubStateDocument doc, bool force, CancellationToken ct = default)
    {
        var cfg = doc.QuotaSettings ?? new QuotaBudgetSettings();
        bool changed = false;

        lock (_lock)
        {
            if (!cfg.EnableCopilotQuota && _cache.Remove("vscode-copilot")) changed = true;
            if (!cfg.EnableCursorQuota && _cache.Remove("cursor")) changed = true;
        }

        if (!cfg.EnableCopilotQuota && !cfg.EnableCursorQuota)
            return changed;

        if (!await _gate.WaitAsync(0, ct).ConfigureAwait(false))
            return changed;

        try
        {
            var now = DateTimeOffset.Now;
            int pollMin = Math.Clamp(cfg.ClaudeOAuthPollMinutes <= 0 ? 5 : cfg.ClaudeOAuthPollMinutes, 5, 120);
            int warnPct = Math.Clamp(cfg.WarnPercent <= 0 ? 65 : cfg.WarnPercent, 10, 98);
            int critPct = Math.Clamp(cfg.CriticalPercent <= 0 ? 85 : cfg.CriticalPercent, warnPct + 1, 99);

            if (cfg.EnableCopilotQuota && ShouldRefresh("vscode-copilot", now, pollMin, force))
            {
                changed |= await RefreshCopilotAsync(doc, now, warnPct, critPct, ct).ConfigureAwait(false);
            }

            if (cfg.EnableCursorQuota && ShouldRefresh("cursor", now, pollMin, force))
            {
                changed |= await RefreshCursorAsync(doc, now, warnPct, critPct, ct).ConfigureAwait(false);
            }
        }
        finally
        {
            _gate.Release();
        }
        return changed;
    }

    private bool ShouldRefresh(string seatId, DateTimeOffset now, int pollMin, bool force)
    {
        lock (_lock)
        {
            if (_cooldownUntil.TryGetValue(seatId, out var cd) && now < cd) return false;
            if (!force && _lastAttempt.TryGetValue(seatId, out var last) && (now - last).TotalMinutes < pollMin) return false;
            _lastAttempt[seatId] = now;
            return true;
        }
    }

    private async Task<bool> RefreshCopilotAsync(HubStateDocument doc, DateTimeOffset now, int warnPct, int critPct, CancellationToken ct)
    {
        const string seatId = "vscode-copilot";
        var seat = doc.Seats.FirstOrDefault(s => s.Id.Equals(seatId, StringComparison.OrdinalIgnoreCase));
        if (seat == null || !seat.Enabled || seat.LocalPort <= 0)
        {
            SetSnap(seatId, new LiveQuotaSnapshot { SeatId = seatId, SourceKind = "oauth_api", FetchedAt = now, Error = "请先启用 VS Code Copilot 席位独立出口" });
            return true;
        }

        string? token = TryReadLocalCopilotToken();
        if (string.IsNullOrWhiteSpace(token))
        {
            SetSnap(seatId, new LiveQuotaSnapshot { SeatId = seatId, SourceKind = "oauth_api", FetchedAt = now, Error = "未检测到本机 GitHub Copilot 登录凭据 (hosts.json)" });
            return true;
        }

        try
        {
            using var http = CreateSeatProxyClient(seat.LocalPort);
            using var req = new HttpRequestMessage(HttpMethod.Get, "https://api.github.com/copilot_internal/user");
            req.Headers.Authorization = new AuthenticationHeaderValue("token", token);
            req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/json"));

            using var resp = await http.SendAsync(req, ct).ConfigureAwait(false);
            if ((int)resp.StatusCode == 429)
            {
                ApplyBackoff(seatId, now, "GitHub Copilot 配额接口限流 (429)，已自动退避冷却");
                return true;
            }
            if (!resp.IsSuccessStatusCode)
            {
                SetSnap(seatId, new LiveQuotaSnapshot { SeatId = seatId, SourceKind = "oauth_api", FetchedAt = now, Error = $"Copilot 配额返回 HTTP {(int)resp.StatusCode}" });
                return true;
            }

            string json = await resp.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
            var parsed = ParseCopilotQuotaJson(json, now, warnPct, critPct);
            if (parsed != null)
            {
                ClearBackoff(seatId);
                SetSnap(seatId, parsed);
                return true;
            }
        }
        catch (OperationCanceledException) when (ct.IsCancellationRequested)
        {
            throw;
        }
        catch (Exception ex)
        {
            SetSnap(seatId, new LiveQuotaSnapshot { SeatId = seatId, SourceKind = "oauth_api", FetchedAt = now, Error = $"Copilot 独立出口查询失败：{ex.Message}" });
            return true;
        }
        return false;
    }

    private async Task<bool> RefreshCursorAsync(HubStateDocument doc, DateTimeOffset now, int warnPct, int critPct, CancellationToken ct)
    {
        const string seatId = "cursor";
        var seat = doc.Seats.FirstOrDefault(s => s.Id.Equals(seatId, StringComparison.OrdinalIgnoreCase));
        if (seat == null || !seat.Enabled || seat.LocalPort <= 0)
        {
            SetSnap(seatId, new LiveQuotaSnapshot { SeatId = seatId, SourceKind = "oauth_api", FetchedAt = now, Error = "请先启用 Cursor 席位独立出口" });
            return true;
        }

        string? token = TryReadLocalCursorAccessToken();
        if (string.IsNullOrWhiteSpace(token))
        {
            SetSnap(seatId, new LiveQuotaSnapshot { SeatId = seatId, SourceKind = "oauth_api", FetchedAt = now, Error = "未检测到本机 Cursor 登录凭据 (state.vscdb)" });
            return true;
        }

        try
        {
            using var http = CreateSeatProxyClient(seat.LocalPort);
            using var req = new HttpRequestMessage(HttpMethod.Get, "https://www.cursor.com/api/usage");
            req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
            req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/json"));

            using var resp = await http.SendAsync(req, ct).ConfigureAwait(false);
            if ((int)resp.StatusCode == 429)
            {
                ApplyBackoff(seatId, now, "Cursor 配额接口限流 (429)，已自动退避冷却");
                return true;
            }
            if (!resp.IsSuccessStatusCode)
            {
                SetSnap(seatId, new LiveQuotaSnapshot { SeatId = seatId, SourceKind = "oauth_api", FetchedAt = now, Error = $"Cursor 配额返回 HTTP {(int)resp.StatusCode}" });
                return true;
            }

            string json = await resp.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
            var parsed = ParseCursorUsageJson(json, now, warnPct, critPct);
            if (parsed != null)
            {
                ClearBackoff(seatId);
                SetSnap(seatId, parsed);
                return true;
            }
        }
        catch (OperationCanceledException) when (ct.IsCancellationRequested)
        {
            throw;
        }
        catch (Exception ex)
        {
            SetSnap(seatId, new LiveQuotaSnapshot { SeatId = seatId, SourceKind = "oauth_api", FetchedAt = now, Error = $"Cursor 独立出口查询失败：{ex.Message}" });
            return true;
        }
        return false;
    }

    // ==================== 纯函数解析器（100% 单元测试覆盖） ====================

    public static LiveQuotaSnapshot? ParseCopilotQuotaJson(string json, DateTimeOffset now, int warnPct = 65, int critPct = 85)
    {
        if (string.IsNullOrWhiteSpace(json)) return null;
        try
        {
            using var doc = JsonDocument.Parse(json);
            var root = doc.RootElement;
            string plan = root.TryGetProperty("copilot_plan", out var pEl) && pEl.ValueKind == JsonValueKind.String
                ? pEl.GetString()!.ToUpperInvariant()
                : "COPILOT";

            DateTimeOffset? resetAt = null;
            if (root.TryGetProperty("quota_reset_date_utc", out var rEl) && rEl.ValueKind == JsonValueKind.String
                && DateTimeOffset.TryParse(rEl.GetString(), out var parsedReset))
            {
                resetAt = parsedReset;
            }

            var windows = new List<QuotaWindowDto>();
            if (root.TryGetProperty("quota_snapshots", out var qs) && qs.ValueKind == JsonValueKind.Object)
            {
                TryAddCopilotQuotaWindow(qs, "premium_interactions", "高级对话额度", resetAt, now, warnPct, critPct, windows);
                TryAddCopilotQuotaWindow(qs, "chat", "Chat 对话", resetAt, now, warnPct, critPct, windows);
                TryAddCopilotQuotaWindow(qs, "completions", "代码补全", resetAt, now, warnPct, critPct, windows);
            }

            if (windows.Count == 0) return null;
            return new LiveQuotaSnapshot
            {
                SeatId = "vscode-copilot",
                SourceKind = "oauth_api",
                PlanBadge = plan,
                FetchedAt = now,
                Windows = windows.Take(2).ToList()
            };
        }
        catch { return null; }
    }

    private static void TryAddCopilotQuotaWindow(
        JsonElement snapshots,
        string propName,
        string label,
        DateTimeOffset? resetAt,
        DateTimeOffset now,
        int warnPct,
        int critPct,
        List<QuotaWindowDto> windows)
    {
        if (!snapshots.TryGetProperty(propName, out var el) || el.ValueKind != JsonValueKind.Object) return;
        bool unlimited = el.TryGetProperty("unlimited", out var uEl) && uEl.ValueKind == JsonValueKind.True;
        if (unlimited)
        {
            windows.Add(new QuotaWindowDto
            {
                Key = $"copilot-{propName}",
                Label = label,
                WindowMinutes = 43200,
                UsedPercent = 0,
                UsedDisplay = "无限制",
                SubDisplay = "Unlimited",
                IsNativeServerPercent = true,
                Tone = "ok"
            });
            return;
        }

        if (el.TryGetProperty("percent_remaining", out var prEl) && prEl.ValueKind == JsonValueKind.Number)
        {
            double rem = Math.Clamp(prEl.GetDouble(), 0, 100);
            double used = Math.Round(100 - rem, 1);
            windows.Add(new QuotaWindowDto
            {
                Key = $"copilot-{propName}",
                Label = label,
                WindowMinutes = 43200,
                UsedPercent = used,
                UsedDisplay = $"已用 {used:0.#}% · 剩 {rem:0.#}%",
                SubDisplay = resetAt.HasValue && resetAt.Value > now ? $"{(int)Math.Ceiling((resetAt.Value - now).TotalDays)} 天后重置" : null,
                ResetsAt = resetAt,
                IsNativeServerPercent = true,
                Tone = used >= critPct ? "critical" : (used >= warnPct ? "warn" : "ok")
            });
        }
    }

    public static LiveQuotaSnapshot? ParseCursorUsageJson(string json, DateTimeOffset now, int warnPct = 65, int critPct = 85)
    {
        if (string.IsNullOrWhiteSpace(json)) return null;
        try
        {
            using var doc = JsonDocument.Parse(json);
            var root = doc.RootElement;
            var windows = new List<QuotaWindowDto>();

            foreach (var prop in root.EnumerateObject())
            {
                if (prop.Value.ValueKind != JsonValueKind.Object) continue;
                if (!prop.Value.TryGetProperty("numRequests", out var reqEl) || reqEl.ValueKind != JsonValueKind.Number) continue;
                double usedReq = reqEl.GetDouble();
                double maxReq = prop.Value.TryGetProperty("maxRequestUsage", out var maxEl) && maxEl.ValueKind == JsonValueKind.Number
                    ? maxEl.GetDouble()
                    : 0;
                if (maxReq <= 0) continue;

                double pct = Math.Round(Math.Clamp(usedReq * 100.0 / maxReq, 0, 100), 1);
                windows.Add(new QuotaWindowDto
                {
                    Key = $"cursor-{prop.Name}",
                    Label = prop.Name.Contains("gpt-4", StringComparison.OrdinalIgnoreCase) ? "快速高级请求" : prop.Name,
                    WindowMinutes = 43200,
                    UsedPercent = pct,
                    UsedDisplay = $"{usedReq} / {maxReq} ({pct:0.#}%)",
                    SubDisplay = $"剩 {Math.Max(0, maxReq - usedReq)} 次",
                    IsNativeServerPercent = true,
                    Tone = pct >= critPct ? "critical" : (pct >= warnPct ? "warn" : "ok")
                });
            }

            if (windows.Count == 0) return null;
            return new LiveQuotaSnapshot
            {
                SeatId = "cursor",
                SourceKind = "oauth_api",
                PlanBadge = "CURSOR",
                FetchedAt = now,
                Windows = windows.Take(2).ToList()
            };
        }
        catch { return null; }
    }

    // ==================== 本机只读凭据读取（零落盘、零日志） ====================

    private static string? TryReadLocalCopilotToken()
    {
        string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        string localApp = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        string[] candidates =
        [
            Path.Combine(localApp, "github-copilot", "hosts.json"),
            Path.Combine(localApp, "github-copilot", "apps.json"),
            Path.Combine(home, ".config", "github-copilot", "hosts.json"),
            Path.Combine(home, ".config", "github-copilot", "apps.json")
        ];

        foreach (string p in candidates)
        {
            if (!File.Exists(p)) continue;
            try
            {
                using var doc = JsonDocument.Parse(File.ReadAllText(p));
                foreach (var prop in doc.RootElement.EnumerateObject())
                {
                    if (prop.Value.ValueKind == JsonValueKind.Object
                        && prop.Value.TryGetProperty("oauth_token", out var tok)
                        && tok.ValueKind == JsonValueKind.String
                        && !string.IsNullOrWhiteSpace(tok.GetString()))
                    {
                        return tok.GetString()!.Trim();
                    }
                }
            }
            catch { }
        }
        return null;
    }

    private static string? TryReadLocalCursorAccessToken()
    {
        string appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
        string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        string[] candidates =
        [
            Path.Combine(appData, "Cursor", "User", "globalStorage", "state.vscdb"),
            Path.Combine(home, "Library", "Application Support", "Cursor", "User", "globalStorage", "state.vscdb")
        ];

        foreach (string dbPath in candidates)
        {
            if (!File.Exists(dbPath)) continue;
            IntPtr db = IntPtr.Zero;
            try
            {
                int flags = 0x00000001 | 0x00008000; // READONLY | NOMUTEX
                int rc = OperatingSystem.IsWindows()
                    ? WinSql.sqlite3_open_v2(dbPath, out db, flags, null)
                    : UnixSql.sqlite3_open_v2(dbPath, out db, flags, null);
                if (rc != 0 || db == IntPtr.Zero) continue;

                string sql = "SELECT value FROM ItemTable WHERE key = 'cursorAuth/accessToken' LIMIT 1";
                int prc = OperatingSystem.IsWindows()
                    ? WinSql.sqlite3_prepare_v2(db, sql, -1, out IntPtr stmt, IntPtr.Zero)
                    : UnixSql.sqlite3_prepare_v2(db, sql, -1, out stmt, IntPtr.Zero);
                if (prc != 0 || stmt == IntPtr.Zero) continue;
                try
                {
                    int src = OperatingSystem.IsWindows() ? WinSql.sqlite3_step(stmt) : UnixSql.sqlite3_step(stmt);
                    if (src == 100)
                    {
                        IntPtr ptr = OperatingSystem.IsWindows() ? WinSql.sqlite3_column_text(stmt, 0) : UnixSql.sqlite3_column_text(stmt, 0);
                        string? val = ptr == IntPtr.Zero ? null : Marshal.PtrToStringUTF8(ptr)?.Trim();
                        if (!string.IsNullOrWhiteSpace(val)) return val;
                    }
                }
                finally
                {
                    if (OperatingSystem.IsWindows()) WinSql.sqlite3_finalize(stmt);
                    else UnixSql.sqlite3_finalize(stmt);
                }
            }
            catch { }
            finally
            {
                if (db != IntPtr.Zero)
                {
                    try { if (OperatingSystem.IsWindows()) WinSql.sqlite3_close_v2(db); else UnixSql.sqlite3_close_v2(db); } catch { }
                }
            }
        }
        return null;
    }

    private static HttpClient CreateSeatProxyClient(int localPort)
    {
        var handler = new SocketsHttpHandler
        {
            Proxy = new WebProxy($"http://127.0.0.1:{localPort}"),
            UseProxy = true,
            ConnectTimeout = TimeSpan.FromSeconds(6)
        };
        var http = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(10) };
        http.DefaultRequestHeaders.UserAgent.ParseAdd($"AgentProxyHub/{ProjectMetadata.Version}");
        return http;
    }

    private void SetSnap(string seatId, LiveQuotaSnapshot snap)
    {
        lock (_lock) _cache[seatId] = snap;
    }

    private void ClearBackoff(string seatId)
    {
        lock (_lock)
        {
            _consecutive429[seatId] = 0;
            _cooldownUntil.Remove(seatId);
        }
    }

    private void ApplyBackoff(string seatId, DateTimeOffset now, string msg)
    {
        lock (_lock)
        {
            int c = _consecutive429.TryGetValue(seatId, out int prev) ? prev + 1 : 1;
            _consecutive429[seatId] = c;
            int waitMin = Math.Min(60, 10 * (1 << Math.Min(c - 1, 3)));
            _cooldownUntil[seatId] = now.AddMinutes(waitMin);
            _cache[seatId] = new LiveQuotaSnapshot { SeatId = seatId, SourceKind = "oauth_api", FetchedAt = now, Error = $"{msg}（{waitMin}m）" };
        }
    }

    private static class WinSql
    {
        private const string Dll = "winsqlite3.dll";
        [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
        public static extern int sqlite3_open_v2([MarshalAs(UnmanagedType.LPUTF8Str)] string filename, out IntPtr ppDb, int flags, [MarshalAs(UnmanagedType.LPUTF8Str)] string? zVfs);
        [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
        public static extern int sqlite3_close_v2(IntPtr db);
        [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
        public static extern int sqlite3_prepare_v2(IntPtr db, [MarshalAs(UnmanagedType.LPUTF8Str)] string zSql, int nByte, out IntPtr ppStmt, IntPtr pzTail);
        [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
        public static extern int sqlite3_step(IntPtr stmt);
        [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
        public static extern int sqlite3_finalize(IntPtr stmt);
        [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
        public static extern IntPtr sqlite3_column_text(IntPtr stmt, int iCol);
    }

    private static class UnixSql
    {
        private const string Dll = "sqlite3";
        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
        public static extern int sqlite3_open_v2([MarshalAs(UnmanagedType.LPUTF8Str)] string filename, out IntPtr ppDb, int flags, [MarshalAs(UnmanagedType.LPUTF8Str)] string? zVfs);
        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
        public static extern int sqlite3_close_v2(IntPtr db);
        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
        public static extern int sqlite3_prepare_v2(IntPtr db, [MarshalAs(UnmanagedType.LPUTF8Str)] string zSql, int nByte, out IntPtr ppStmt, IntPtr pzTail);
        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
        public static extern int sqlite3_step(IntPtr stmt);
        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
        public static extern int sqlite3_finalize(IntPtr stmt);
        [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
        public static extern IntPtr sqlite3_column_text(IntPtr stmt, int iCol);
    }
}
