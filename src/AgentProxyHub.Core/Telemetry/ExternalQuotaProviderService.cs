using System.Collections.Concurrent;
using System.Diagnostics;
using System.Globalization;
using System.Text;
using System.Text.Json;
using AgentProxyHub.Core.Models;

namespace AgentProxyHub.Core.Telemetry;

/// <summary>
/// 通用外部配额 JSON CLI 适配器（默认关闭，仅执行用户显式配置的命令如 agusage --json / codexbar --json）
/// </summary>
public sealed class ExternalQuotaProviderService
{
    private readonly ConcurrentDictionary<string, LiveQuotaSnapshot> _cache = new(StringComparer.OrdinalIgnoreCase);
    private readonly ConcurrentDictionary<string, DateTimeOffset> _lastAttempt = new(StringComparer.OrdinalIgnoreCase);
    private readonly SemaphoreSlim _refreshGate = new(1, 1);

    /// <summary>
    /// 读取内存中的最新缓存快照（纯内存操作，绝不阻塞 HTTP 请求）
    /// </summary>
    public IReadOnlyDictionary<string, LiveQuotaSnapshot> GetCachedSnapshots()
    {
        return new Dictionary<string, LiveQuotaSnapshot>(_cache, StringComparer.OrdinalIgnoreCase);
    }

    /// <summary>
    /// 按各席位冷却周期（或手动强制）异步刷新所有配置了 ExternalCommand 的席位
    /// </summary>
    public async Task<bool> RefreshAsync(HubStateDocument doc, bool force, CancellationToken ct = default)
    {
        if (!await _refreshGate.WaitAsync(0, ct).ConfigureAwait(false))
            return false;

        bool changed = false;
        try
        {
            var cfg = doc.QuotaSettings ?? new QuotaBudgetSettings();
            int warnPct = Math.Clamp(cfg.WarnPercent <= 0 ? 65 : cfg.WarnPercent, 10, 98);
            int critPct = Math.Clamp(cfg.CriticalPercent <= 0 ? 85 : cfg.CriticalPercent, warnPct + 1, 99);

            // 清理已移除命令的旧缓存
            var activeCmdSeats = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var kv in cfg.SeatRules)
            {
                if (!string.IsNullOrWhiteSpace(kv.Value?.ExternalCommand))
                    activeCmdSeats.Add(kv.Key);
            }
            foreach (var cachedKey in _cache.Keys)
            {
                if (!activeCmdSeats.Contains(cachedKey))
                {
                    _cache.TryRemove(cachedKey, out _);
                    _lastAttempt.TryRemove(cachedKey, out _);
                    changed = true;
                }
            }

            var now = DateTimeOffset.Now;
            foreach (var kv in cfg.SeatRules)
            {
                ct.ThrowIfCancellationRequested();
                string seatId = kv.Key;
                var rule = kv.Value;
                if (rule == null || string.IsNullOrWhiteSpace(rule.ExternalCommand))
                    continue;

                int pollMinutes = Math.Clamp(rule.ExternalPollMinutes <= 0 ? 5 : rule.ExternalPollMinutes, 3, 120);
                if (!force && _lastAttempt.TryGetValue(seatId, out var lastTs) && (now - lastTs).TotalMinutes < pollMinutes)
                    continue;

                _lastAttempt[seatId] = now;
                var snap = await ExecuteCommandAsync(seatId, rule.ExternalCommand.Trim(), now, warnPct, critPct, ct).ConfigureAwait(false);
                _cache[seatId] = snap;
                changed = true;
            }
        }
        finally
        {
            _refreshGate.Release();
        }

        return changed;
    }

    private static async Task<LiveQuotaSnapshot> ExecuteCommandAsync(
        string seatId,
        string commandLine,
        DateTimeOffset now,
        int warnPct,
        int critPct,
        CancellationToken ct)
    {
        var (fileName, args) = SplitCommandLine(commandLine);
        if (string.IsNullOrWhiteSpace(fileName))
        {
            return new LiveQuotaSnapshot
            {
                SeatId = seatId,
                SourceKind = "external_cli",
                FetchedAt = now,
                Error = "外部配额命令为空"
            };
        }

        try
        {
            using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            cts.CancelAfter(TimeSpan.FromSeconds(8));

            var psi = new ProcessStartInfo
            {
                FileName = fileName,
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                StandardOutputEncoding = Encoding.UTF8,
                StandardErrorEncoding = Encoding.UTF8
            };
            foreach (var a in args)
                psi.ArgumentList.Add(a);

            using var proc = Process.Start(psi);
            if (proc == null)
            {
                return new LiveQuotaSnapshot
                {
                    SeatId = seatId,
                    SourceKind = "external_cli",
                    FetchedAt = now,
                    Error = $"无法启动外部命令: {fileName}"
                };
            }

            var outTask = ReadBoundedAsync(proc.StandardOutput, 256 * 1024, cts.Token);
            var errTask = ReadBoundedAsync(proc.StandardError, 16 * 1024, cts.Token);
            try
            {
                await proc.WaitForExitAsync(cts.Token).ConfigureAwait(false);
            }
            catch
            {
                try
                {
                    if (!proc.HasExited)
                        proc.Kill(entireProcessTree: true);
                }
                catch { }
                throw;
            }
            string stdout = await outTask.ConfigureAwait(false);
            string stderr = await errTask.ConfigureAwait(false);

            if (proc.ExitCode != 0)
            {
                string briefErr = string.IsNullOrWhiteSpace(stderr)
                    ? $"退出码 {proc.ExitCode}"
                    : stderr.Trim().Split('\n')[0].Trim();
                if (briefErr.Length > 80) briefErr = briefErr[..80] + "…";
                return new LiveQuotaSnapshot
                {
                    SeatId = seatId,
                    SourceKind = "external_cli",
                    FetchedAt = now,
                    Error = $"外部 CLI 失败 ({briefErr})"
                };
            }

            var parsed = ParseExternalQuotaJson(stdout, seatId, now, warnPct, critPct);
            if (parsed == null || parsed.Windows.Count == 0)
            {
                return new LiveQuotaSnapshot
                {
                    SeatId = seatId,
                    SourceKind = "external_cli",
                    FetchedAt = now,
                    Error = "外部 CLI 输出未包含有效配额字段"
                };
            }

            return parsed;
        }
        catch (OperationCanceledException)
        {
            return new LiveQuotaSnapshot
            {
                SeatId = seatId,
                SourceKind = "external_cli",
                FetchedAt = now,
                Error = "外部 CLI 执行超时 (8s)"
            };
        }
        catch (Exception ex)
        {
            string msg = ex.Message.Length > 80 ? ex.Message[..80] + "…" : ex.Message;
            return new LiveQuotaSnapshot
            {
                SeatId = seatId,
                SourceKind = "external_cli",
                FetchedAt = now,
                Error = $"外部 CLI 不可用: {msg}"
            };
        }
    }

    private static async Task<string> ReadBoundedAsync(StreamReader reader, int maxChars, CancellationToken ct)
    {
        var sb = new StringBuilder();
        char[] buf = new char[4096];
        while (true)
        {
            int n = await reader.ReadAsync(buf.AsMemory(0, buf.Length), ct).ConfigureAwait(false);
            if (n <= 0) break;
            if (sb.Length < maxChars)
            {
                int take = Math.Min(n, maxChars - sb.Length);
                sb.Append(buf, 0, take);
            }
            // 超出保存上限后继续丢弃式排空管道，彻底避免子进程写满缓冲区死锁
        }
        return sb.ToString();
    }

    /// <summary>
    /// 拆分带引号的可执行文件路径与参数，绝不经由 shell 解释器执行
    /// </summary>
    public static (string FileName, List<string> Args) SplitCommandLine(string commandLine)
    {
        var tokens = new List<string>();
        var current = new StringBuilder();
        bool inQuotes = false;
        char quoteChar = '\0';

        foreach (char ch in commandLine.Trim())
        {
            if (inQuotes)
            {
                if (ch == quoteChar)
                {
                    inQuotes = false;
                }
                else
                {
                    current.Append(ch);
                }
            }
            else if (ch is '"' or '\'')
            {
                inQuotes = true;
                quoteChar = ch;
            }
            else if (char.IsWhiteSpace(ch))
            {
                if (current.Length > 0)
                {
                    tokens.Add(current.ToString());
                    current.Clear();
                }
            }
            else
            {
                current.Append(ch);
            }
        }
        if (current.Length > 0)
            tokens.Add(current.ToString());

        if (tokens.Count == 0) return (string.Empty, []);
        return (tokens[0], tokens.Skip(1).ToList());
    }

    /// <summary>
    /// 通用多格式 JSON 配额解析器：兼容标准契约、agusage --json (remainingFraction/resetTime) 与 codexbar --json
    /// </summary>
    public static LiveQuotaSnapshot? ParseExternalQuotaJson(
        string json,
        string seatId,
        DateTimeOffset now,
        int warnPct = 65,
        int critPct = 85)
    {
        if (string.IsNullOrWhiteSpace(json)) return null;

        // 跳过前置非 JSON 日志行（兼容 [INFO] 等带方括号日志前缀）
        if (!TryParseJsonDocumentSkippingLogNoise(json, out JsonDocument? doc) || doc == null)
            return null;

        try
        {
            using (doc)
            {
            var root = doc.RootElement;
            string? planBadge = null;
            string? creditsBadge = null;
            var rawWindows = new List<QuotaWindowDto>();

            if (root.ValueKind == JsonValueKind.Array)
            {
                ExtractWindowArray(root, rawWindows, now, warnPct, critPct);
            }
            else if (root.ValueKind == JsonValueKind.Object)
            {
                planBadge = TryGetString(root, "plan")
                    ?? TryGetString(root, "planType")
                    ?? TryGetString(root, "plan_type")
                    ?? TryGetString(root, "tier");
                if (!string.IsNullOrWhiteSpace(planBadge))
                    planBadge = planBadge.Trim().ToUpperInvariant();

                if (TryGetDouble(root, "credits", out double cred) && cred > 0)
                    creditsBadge = $"Credits {cred:N0}";
                else if (TryGetDouble(root, "creditsBalance", out double cred2) && cred2 > 0)
                    creditsBadge = $"Credits {cred2:N0}";

                // 1) 标准数组字段：windows / quotas / models / pools / buckets / items
                foreach (var arrName in new[] { "windows", "quotas", "models", "pools", "buckets", "items" })
                {
                    if (root.TryGetProperty(arrName, out var arrEl) && arrEl.ValueKind == JsonValueKind.Array)
                    {
                        ExtractWindowArray(arrEl, rawWindows, now, warnPct, critPct);
                    }
                }

                // 2) 命名窗口对象：five_hour / session / primary / daily / seven_day / weekly / secondary
                TryExtractNamedWindow(root, "five_hour", "5h 窗口", 300, rawWindows, now, warnPct, critPct);
                TryExtractNamedWindow(root, "session", "5h 窗口", 300, rawWindows, now, warnPct, critPct);
                TryExtractNamedWindow(root, "primary", "主额度", 300, rawWindows, now, warnPct, critPct);
                TryExtractNamedWindow(root, "daily", "日额度", 1440, rawWindows, now, warnPct, critPct);
                TryExtractNamedWindow(root, "seven_day", "周额度", 10080, rawWindows, now, warnPct, critPct);
                TryExtractNamedWindow(root, "weekly", "周额度", 10080, rawWindows, now, warnPct, critPct);
                TryExtractNamedWindow(root, "secondary", "周额度", 10080, rawWindows, now, warnPct, critPct);

                // 3) 若顶层本身就是单个配额对象（含 remainingFraction / usedPercent）
                if (rawWindows.Count == 0)
                {
                    var single = TryParseWindowObject(root, "实时额度", 0, 0, now, warnPct, critPct);
                    if (single != null) rawWindows.Add(single);
                }
            }

            if (rawWindows.Count == 0)
                return null;

            // 多模型池去重：同名标签保留最紧缺（已用百分比最高）的条目，最多保留 3 条
            var deduped = rawWindows
                .GroupBy(w => w.Label, StringComparer.OrdinalIgnoreCase)
                .Select(g => g.OrderByDescending(x => x.UsedPercent ?? -1).First())
                .OrderByDescending(w => w.UsedPercent ?? -1)
                .Take(3)
                .ToList();

            return new LiveQuotaSnapshot
            {
                SeatId = seatId,
                SourceKind = "external_cli",
                PlanBadge = planBadge ?? "CLI 实时",
                CreditsBadge = creditsBadge,
                Windows = deduped,
                FetchedAt = now
            };
            }
        }
        catch
        {
            return null;
        }
    }

    private static void ExtractWindowArray(
        JsonElement arr,
        List<QuotaWindowDto> target,
        DateTimeOffset now,
        int warnPct,
        int critPct)
    {
        int idx = 0;
        foreach (var item in arr.EnumerateArray())
        {
            if (item.ValueKind != JsonValueKind.Object) continue;
            var w = TryParseWindowObject(item, null, 0, idx++, now, warnPct, critPct);
            if (w != null) target.Add(w);
        }
    }

    private static void TryExtractNamedWindow(
        JsonElement root,
        string propName,
        string defaultLabel,
        int defaultWindowMins,
        List<QuotaWindowDto> target,
        DateTimeOffset now,
        int warnPct,
        int critPct)
    {
        if (!root.TryGetProperty(propName, out var obj) || obj.ValueKind != JsonValueKind.Object)
            return;
        var w = TryParseWindowObject(obj, defaultLabel, defaultWindowMins, target.Count, now, warnPct, critPct);
        if (w != null) target.Add(w);
    }

    private static QuotaWindowDto? TryParseWindowObject(
        JsonElement obj,
        string? defaultLabel,
        int defaultWindowMins,
        int index,
        DateTimeOffset now,
        int warnPct,
        int critPct)
    {
        double? usedPct = null;

        if (TryGetDouble(obj, "usedPercent", out double up) || TryGetDouble(obj, "used_percent", out up))
        {
            usedPct = up;
        }
        else if (TryGetDouble(obj, "utilization", out double util))
        {
            // utilization 常见两种口径：0~1 小数（如 0.42）或 0~100 百分比（如 42）
            usedPct = util > 0 && util <= 1.0 ? util * 100.0 : util;
        }
        else if (TryGetDouble(obj, "remainingFraction", out double rf) || TryGetDouble(obj, "remaining_fraction", out rf))
        {
            double frac = rf > 1.0 ? rf / 100.0 : rf;
            usedPct = (1.0 - Math.Clamp(frac, 0, 1)) * 100.0;
        }
        else if (TryGetDouble(obj, "remainingPercent", out double rp) || TryGetDouble(obj, "remaining_percent", out rp))
        {
            usedPct = 100.0 - Math.Clamp(rp, 0, 100);
        }
        else if (obj.TryGetProperty("quotaInfo", out var qi) && qi.ValueKind == JsonValueKind.Object)
        {
            if (TryGetDouble(qi, "remainingFraction", out double qrf))
                usedPct = (1.0 - Math.Clamp(qrf, 0, 1)) * 100.0;
        }

        if (!usedPct.HasValue)
            return null;

        DateTimeOffset? resetsAt = TryGetDateTimeOffset(obj, "resetsAt")
            ?? TryGetDateTimeOffset(obj, "resets_at")
            ?? TryGetDateTimeOffset(obj, "resetTime")
            ?? TryGetDateTimeOffset(obj, "reset_at");

        if (!resetsAt.HasValue && obj.TryGetProperty("quotaInfo", out var qi2) && qi2.ValueKind == JsonValueKind.Object)
            resetsAt = TryGetDateTimeOffset(qi2, "resetTime") ?? TryGetDateTimeOffset(qi2, "resetsAt");

        int winMins = defaultWindowMins;
        if (TryGetDouble(obj, "windowMinutes", out double wm) || TryGetDouble(obj, "window_minutes", out wm))
            winMins = (int)Math.Round(wm);

        string label = TryGetString(obj, "label")
            ?? TryGetString(obj, "name")
            ?? TryGetString(obj, "model")
            ?? TryGetString(obj, "pool")
            ?? defaultLabel
            ?? (winMins > 0 ? UsageStatsService.FormatWindowLabel(winMins) : $"配额 #{index + 1}");

        bool expired = resetsAt.HasValue && resetsAt.Value <= now;
        double effectiveUsed = expired ? 0 : Math.Clamp(Math.Round(usedPct.Value, 1), 0, 100);
        double effectiveRemaining = Math.Clamp(Math.Round(100.0 - effectiveUsed, 1), 0, 100);

        string countdown = resetsAt.HasValue
            ? (expired ? "新周期已重置" : FormatCountdown(resetsAt.Value, now))
            : "实时配额";

        return new QuotaWindowDto
        {
            Key = $"ext-{index}-{label}",
            Label = label,
            WindowMinutes = winMins,
            UsedPercent = effectiveUsed,
            UsedDisplay = $"已用 {effectiveUsed:0.#}% · 剩 {effectiveRemaining:0.#}%",
            SubDisplay = countdown,
            ResetsAt = resetsAt,
            IsNativeServerPercent = true,
            Tone = effectiveUsed >= critPct ? "critical" : (effectiveUsed >= warnPct ? "warn" : "ok")
        };
    }

    private static bool TryParseJsonDocumentSkippingLogNoise(string raw, out JsonDocument? doc)
    {
        doc = null;
        int idx = 0;
        while (idx < raw.Length)
        {
            int next = raw.IndexOfAny(['{', '['], idx);
            if (next < 0) return false;
            try
            {
                doc = JsonDocument.Parse(raw[next..].Trim());
                return true;
            }
            catch
            {
                idx = next + 1;
            }
        }
        return false;
    }

    private static string? TryGetString(JsonElement obj, string name)
    {
        if (obj.TryGetProperty(name, out var el) && el.ValueKind == JsonValueKind.String)
        {
            var s = el.GetString();
            return string.IsNullOrWhiteSpace(s) ? null : s.Trim();
        }
        return null;
    }

    private static bool TryGetDouble(JsonElement obj, string name, out double value)
    {
        value = 0;
        if (!obj.TryGetProperty(name, out var el)) return false;
        if (el.ValueKind == JsonValueKind.Number && el.TryGetDouble(out value)) return true;
        if (el.ValueKind == JsonValueKind.String && double.TryParse(el.GetString(), NumberStyles.Float, CultureInfo.InvariantCulture, out value))
            return true;
        return false;
    }

    private static DateTimeOffset? TryGetDateTimeOffset(JsonElement obj, string name)
    {
        if (!obj.TryGetProperty(name, out var el)) return null;
        if (el.ValueKind == JsonValueKind.String)
        {
            var raw = el.GetString();
            if (!string.IsNullOrWhiteSpace(raw) && DateTimeOffset.TryParse(raw, CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind, out var dto))
                return dto.ToLocalTime();
        }
        else if (el.ValueKind == JsonValueKind.Number && el.TryGetInt64(out long unix))
        {
            if (unix > 1_000_000_000_000L)
                return DateTimeOffset.FromUnixTimeMilliseconds(unix).ToLocalTime();
            if (unix > 1_000_000_000L)
                return DateTimeOffset.FromUnixTimeSeconds(unix).ToLocalTime();
        }
        return null;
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
