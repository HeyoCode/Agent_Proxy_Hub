using System.Globalization;
using System.Net;
using System.Net.Http.Headers;
using System.Text.Json;
using AgentProxyHub.Core.Models;

namespace AgentProxyHub.Core.Telemetry;

/// <summary>
/// Claude Code 官方 OAuth 实时配额查询客户端（默认关闭，强制走 claude 席位独立出口代理防 IP 串线，内置 ≥5m 缓存与 429 退避）
/// </summary>
public sealed class ClaudeOAuthQuotaClient
{
    private const string UsageEndpoint = "https://api.anthropic.com/api/oauth/usage";
    private readonly object _lock = new();
    private readonly SemaphoreSlim _refreshGate = new(1, 1);
    private LiveQuotaSnapshot? _cached;
    private DateTimeOffset _lastAttempt = DateTimeOffset.MinValue;
    private DateTimeOffset _cooldownUntil = DateTimeOffset.MinValue;
    private int _consecutive429Count;

    /// <summary>
    /// 读取内存缓存快照（纯内存无阻塞）
    /// </summary>
    public LiveQuotaSnapshot? GetCachedSnapshot()
    {
        lock (_lock) return _cached;
    }

    /// <summary>
    /// 异步刷新 Claude Code 官方 OAuth 配额（未启用开关时立即清除缓存并返回）
    /// </summary>
    public async Task<bool> RefreshAsync(HubStateDocument doc, bool force, CancellationToken ct = default)
    {
        var cfg = doc.QuotaSettings ?? new QuotaBudgetSettings();
        if (!cfg.EnableClaudeOAuthQuota)
        {
            lock (_lock)
            {
                if (_cached != null)
                {
                    _cached = null;
                    return true;
                }
            }
            return false;
        }

        if (!await _refreshGate.WaitAsync(0, ct).ConfigureAwait(false))
            return false;

        try
        {
            var now = DateTimeOffset.Now;
            int pollMinutes = Math.Clamp(cfg.ClaudeOAuthPollMinutes <= 0 ? 5 : cfg.ClaudeOAuthPollMinutes, 5, 120);
            int warnPct = Math.Clamp(cfg.WarnPercent <= 0 ? 65 : cfg.WarnPercent, 10, 98);
            int critPct = Math.Clamp(cfg.CriticalPercent <= 0 ? 85 : cfg.CriticalPercent, warnPct + 1, 99);

            lock (_lock)
            {
                if (now < _cooldownUntil)
                    return false;
                if (!force && (now - _lastAttempt).TotalMinutes < pollMinutes)
                    return false;
                _lastAttempt = now;
            }

            // 1. 强制校验 claude 席位独立出口已启用，防止直连造成本机 IP 串线
            var claudeSeat = doc.Seats.FirstOrDefault(s => s.Id.Equals("claude", StringComparison.OrdinalIgnoreCase));
            if (claudeSeat == null || !claudeSeat.Enabled || claudeSeat.LocalPort <= 0)
            {
                SetSnapshot(new LiveQuotaSnapshot
                {
                    SeatId = "claude",
                    SourceKind = "oauth_api",
                    FetchedAt = now,
                    Error = "请先启用 Claude 席位独立出口后再使用 OAuth 配额"
                });
                return true;
            }

            // 2. 只读读取本机 ~/.claude/.credentials.json（绝不打印或落盘 Token）
            string? token = TryReadLocalClaudeAccessToken();
            if (string.IsNullOrWhiteSpace(token))
            {
                SetSnapshot(new LiveQuotaSnapshot
                {
                    SeatId = "claude",
                    SourceKind = "oauth_api",
                    FetchedAt = now,
                    Error = "未检测到本地 Claude OAuth 凭据 (.credentials.json)"
                });
                return true;
            }

            // 3. 经由 claude 席位独立混合端口请求 Anthropic OAuth Usage 接口
            using var handler = new SocketsHttpHandler
            {
                UseProxy = true,
                Proxy = new WebProxy($"http://127.0.0.1:{claudeSeat.LocalPort}"),
                ConnectTimeout = TimeSpan.FromSeconds(6)
            };
            using var http = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(8) };
            using var req = new HttpRequestMessage(HttpMethod.Get, UsageEndpoint);
            req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
            req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/json"));
            req.Headers.TryAddWithoutValidation("anthropic-beta", "oauth-2025-04-20");
            req.Headers.TryAddWithoutValidation("User-Agent", "claude-code/1.0");

            using var resp = await http.SendAsync(req, ct).ConfigureAwait(false);
            if (resp.StatusCode == (HttpStatusCode)429)
            {
                int backoffMins;
                lock (_lock)
                {
                    _consecutive429Count++;
                    backoffMins = _consecutive429Count >= 2 ? 30 : 15;
                    _cooldownUntil = now.AddMinutes(backoffMins);
                }
                SetSnapshot(new LiveQuotaSnapshot
                {
                    SeatId = "claude",
                    SourceKind = "oauth_api",
                    FetchedAt = now,
                    Error = $"OAuth 触发 429 限流，已自动冷却 {backoffMins}m（回退本地统计）"
                });
                return true;
            }

            if (resp.StatusCode is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden)
            {
                lock (_lock) { _cooldownUntil = now.AddMinutes(60); }
                SetSnapshot(new LiveQuotaSnapshot
                {
                    SeatId = "claude",
                    SourceKind = "oauth_api",
                    FetchedAt = now,
                    Error = "Claude OAuth 凭据已过期，请执行 claude login 重新登录"
                });
                return true;
            }

            if (!resp.IsSuccessStatusCode)
            {
                SetSnapshot(new LiveQuotaSnapshot
                {
                    SeatId = "claude",
                    SourceKind = "oauth_api",
                    FetchedAt = now,
                    Error = $"OAuth 配额查询失败 (HTTP {(int)resp.StatusCode})"
                });
                return true;
            }

            string body = await resp.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
            var parsed = ParseClaudeOAuthUsageJson(body, now, warnPct, critPct);
            if (parsed == null || parsed.Windows.Count == 0)
            {
                SetSnapshot(new LiveQuotaSnapshot
                {
                    SeatId = "claude",
                    SourceKind = "oauth_api",
                    FetchedAt = now,
                    Error = "OAuth 返回内容未包含有效配额窗口"
                });
                return true;
            }

            lock (_lock)
            {
                _consecutive429Count = 0;
                _cooldownUntil = DateTimeOffset.MinValue;
            }
            SetSnapshot(parsed);
            return true;
        }
        catch (OperationCanceledException)
        {
            return false;
        }
        catch (Exception)
        {
            // 严禁把异常中的潜在请求头细节透出
            SetSnapshot(new LiveQuotaSnapshot
            {
                SeatId = "claude",
                SourceKind = "oauth_api",
                FetchedAt = DateTimeOffset.Now,
                Error = "经由 Claude 独立出口查询 OAuth 配额超时或网络不可达"
            });
            return true;
        }
        finally
        {
            _refreshGate.Release();
        }
    }

    private void SetSnapshot(LiveQuotaSnapshot snap)
    {
        lock (_lock) _cached = snap;
    }

    /// <summary>
    /// 只读加载本机 Claude CLI 凭据文件（不落盘、不打印）
    /// </summary>
    public static string? TryReadLocalClaudeAccessToken(string? customConfigDir = null)
    {
        var dirs = new List<string>();
        if (!string.IsNullOrWhiteSpace(customConfigDir))
            dirs.Add(customConfigDir);

        string? envDir = Environment.GetEnvironmentVariable("CLAUDE_CONFIG_DIR");
        if (!string.IsNullOrWhiteSpace(envDir))
            dirs.Add(envDir);

        string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        if (!string.IsNullOrWhiteSpace(home))
            dirs.Add(Path.Combine(home, ".claude"));

        foreach (var dir in dirs.Distinct(StringComparer.OrdinalIgnoreCase))
        {
            string credPath = Path.Combine(dir, ".credentials.json");
            if (!File.Exists(credPath)) continue;

            try
            {
                string raw = File.ReadAllText(credPath);
                using var doc = JsonDocument.Parse(raw);
                var root = doc.RootElement;
                if (root.TryGetProperty("claudeAiOauth", out var oauthObj) && oauthObj.ValueKind == JsonValueKind.Object)
                {
                    if (oauthObj.TryGetProperty("accessToken", out var t) && t.ValueKind == JsonValueKind.String)
                        return t.GetString();
                    if (oauthObj.TryGetProperty("access_token", out var t2) && t2.ValueKind == JsonValueKind.String)
                        return t2.GetString();
                }
                if (root.TryGetProperty("accessToken", out var top) && top.ValueKind == JsonValueKind.String)
                    return top.GetString();
                if (root.TryGetProperty("access_token", out var top2) && top2.ValueKind == JsonValueKind.String)
                    return top2.GetString();
            }
            catch
            {
                // 忽略不可读或格式异常的文件
            }
        }
        return null;
    }

    /// <summary>
    /// 解析 Anthropic /api/oauth/usage 返回 JSON（支持 five_hour / seven_day / seven_day_opus / seven_day_sonnet）
    /// </summary>
    public static LiveQuotaSnapshot? ParseClaudeOAuthUsageJson(
        string json,
        DateTimeOffset now,
        int warnPct = 65,
        int critPct = 85)
    {
        if (string.IsNullOrWhiteSpace(json)) return null;

        try
        {
            using var doc = JsonDocument.Parse(json);
            var root = doc.RootElement;
            if (root.ValueKind != JsonValueKind.Object) return null;

            var windows = new List<QuotaWindowDto>();
            TryAddBucket(root, "five_hour", "5h 会话块", 300, windows, now, warnPct, critPct);
            TryAddBucket(root, "seven_day", "周额度", 10080, windows, now, warnPct, critPct);
            if (windows.Count < 2)
                TryAddBucket(root, "seven_day_sonnet", "Sonnet 周额度", 10080, windows, now, warnPct, critPct);
            if (windows.Count < 2)
                TryAddBucket(root, "seven_day_opus", "Opus 周额度", 10080, windows, now, warnPct, critPct);

            if (windows.Count == 0) return null;

            return new LiveQuotaSnapshot
            {
                SeatId = "claude",
                SourceKind = "oauth_api",
                PlanBadge = "OAuth 实时",
                Windows = windows,
                FetchedAt = now
            };
        }
        catch
        {
            return null;
        }
    }

    private static void TryAddBucket(
        JsonElement root,
        string prop,
        string label,
        int windowMinutes,
        List<QuotaWindowDto> target,
        DateTimeOffset now,
        int warnPct,
        int critPct)
    {
        if (!root.TryGetProperty(prop, out var obj) || obj.ValueKind != JsonValueKind.Object)
            return;

        if (!obj.TryGetProperty("utilization", out var utilEl) || utilEl.ValueKind != JsonValueKind.Number || !utilEl.TryGetDouble(out double rawUtil))
            return;

        DateTimeOffset? resetsAt = null;
        if (obj.TryGetProperty("resets_at", out var resetEl) && resetEl.ValueKind == JsonValueKind.String)
        {
            if (DateTimeOffset.TryParse(resetEl.GetString(), CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind, out var dto))
                resetsAt = dto.ToLocalTime();
        }

        bool expired = resetsAt.HasValue && resetsAt.Value <= now;
        double usedPct = expired ? 0 : Math.Clamp(Math.Round(rawUtil, 1), 0, 100);
        double remPct = Math.Clamp(Math.Round(100.0 - usedPct, 1), 0, 100);

        string sub = resetsAt.HasValue
            ? (expired ? "新周期已重置" : FormatCountdown(resetsAt.Value, now))
            : "OAuth 实时配额";

        target.Add(new QuotaWindowDto
        {
            Key = $"claude-oauth-{prop}",
            Label = label,
            WindowMinutes = windowMinutes,
            UsedPercent = usedPct,
            UsedDisplay = $"已用 {usedPct:0.#}% · 剩 {remPct:0.#}%",
            SubDisplay = sub,
            ResetsAt = resetsAt,
            IsNativeServerPercent = true,
            Tone = usedPct >= critPct ? "critical" : (usedPct >= warnPct ? "warn" : "ok")
        });
    }

    private static string FormatCountdown(DateTimeOffset resetsAt, DateTimeOffset now)
    {
        var diff = resetsAt - now;
        if (diff <= TimeSpan.Zero) return "新周期已重置";
        if (diff.TotalHours < 1) return $"{Math.Max(1, (int)Math.Ceiling(diff.TotalMinutes))}m 后重置";
        if (diff.TotalHours < 24) return $"{(int)diff.TotalHours}h {diff.Minutes}m 后重置";
        return $"{(int)diff.TotalDays}d {diff.Hours}h 后重置";
    }
}
