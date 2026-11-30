using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using AgentProxyHub.Core.Models;

namespace AgentProxyHub.Core.Telemetry;

public sealed record AntigravityProtoUsage(
    long InputTokens,
    long OutputTokens,
    long ThinkingTokens,
    long CacheReadTokens,
    long CacheWriteTokens)
{
    public long TotalTokens => InputTokens + OutputTokens + ThinkingTokens + CacheReadTokens + CacheWriteTokens;
}

public sealed record AntigravityStepMeta(
    DateTimeOffset? Timestamp,
    AntigravityProtoUsage? Usage);

public sealed record AntigravityGenMeta(
    List<int> StepIndices,
    string? ResponseModel,
    AntigravityProtoUsage? Usage,
    double? FirstTokenSeconds,
    double? DurationSeconds);

/// <summary>
/// 零第三方 NuGet 依赖的 Antigravity 原生只读遥测读取器：
/// - 严格使用系统自带 winsqlite3.dll (Windows) / libsqlite3 (macOS/Linux)，并以 SQLITE_OPEN_READONLY | SQLITE_OPEN_NOMUTEX 只读无锁打开
/// - 零依赖二进制 Protobuf Wire 解码器，精准执行 f3 = f9(thinking) + f10(output) 零双计不变式
/// - 结合 .db 与 .db-wal 复合指纹支持实时 WAL 增量检测
/// </summary>
public static class AntigravityNativeTelemetryReader
{
    private const int SQLITE_OK = 0;
    private const int SQLITE_ROW = 100;
    private const int SQLITE_OPEN_READONLY = 0x00000001;
    private const int SQLITE_OPEN_NOMUTEX = 0x00008000;
    private const ulong MAX_POSITIVE_INT64 = 0x7FFF_FFFF_FFFF_FFFFUL;

    public static (DateTime LastWriteUtc, long CompositeLength) GetWalCompositeFingerprint(string dbPath)
    {
        var dbFi = new FileInfo(dbPath);
        if (!dbFi.Exists) return (DateTime.MinValue, 0);

        DateTime maxWrite = dbFi.LastWriteTimeUtc;
        long totalLen = dbFi.Length;

        var walFi = new FileInfo(dbPath + "-wal");
        if (walFi.Exists)
        {
            if (walFi.LastWriteTimeUtc > maxWrite) maxWrite = walFi.LastWriteTimeUtc;
            totalLen += walFi.Length;
        }
        return (maxWrite, totalLen);
    }

    /// <summary>
    /// 零锁只读扫描单个 Antigravity conversations/{id}.db，提取 PLANNER_RESPONSE (step_type=15) 精确 Token 与耗时
    /// </summary>
    public static List<UsageLogEntry> ReadConversationDb(string dbPath, string conversationTag, string? workspaceHint = null)
    {
        var results = new List<UsageLogEntry>();
        if (!File.Exists(dbPath)) return results;

        IntPtr db = IntPtr.Zero;
        try
        {
            int rc = NativeSqlite.OpenReadOnly(dbPath, out db);
            if (rc != SQLITE_OK || db == IntPtr.Zero) return results;

            // 1. 读取 gen_metadata（含 response_model、TTFT、streaming_duration 与精确 usage）
            var genByStep = new Dictionary<int, AntigravityGenMeta>();
            NativeSqlite.QueryBlobs(db, "SELECT data FROM gen_metadata", blob =>
            {
                var gm = DecodeGenMetadata(blob);
                foreach (int idx in gm.StepIndices)
                    genByStep[idx] = gm;
            });

            // 2. 读取 steps WHERE step_type = 15 (PLANNER_RESPONSE)
            string convId = $"agy:{conversationTag}";
            NativeSqlite.QueryStepRows(db, "SELECT idx, metadata FROM steps WHERE step_type = 15 ORDER BY idx ASC", (stepIdx, metaBlob) =>
            {
                var stepMeta = metaBlob != null ? DecodeStepMetadata(metaBlob) : new AntigravityStepMeta(null, null);
                genByStep.TryGetValue(stepIdx, out var genMeta);

                var usage = genMeta?.Usage ?? stepMeta.Usage;
                if (usage == null || usage.TotalTokens <= 0) return;

                DateTimeOffset ts = stepMeta.Timestamp ?? File.GetLastWriteTimeUtc(dbPath);
                string model = !string.IsNullOrWhiteSpace(genMeta?.ResponseModel)
                    ? genMeta.ResponseModel!
                    : "antigravity-sqlite";

                // 合并 Output + Thinking 作为总输出（与主计费口径对齐，同时不双计）
                long totalOut = usage.OutputTokens + usage.ThinkingTokens;
                results.Add(new UsageLogEntry
                {
                    Id = $"agy-db:{conversationTag}:step:{stepIdx}",
                    Timestamp = ts,
                    AppName = "Antigravity",
                    Source = "AGY SQLite (只读)",
                    Model = model,
                    EffectiveInputTokens = usage.InputTokens,
                    OutputTokens = totalOut,
                    CacheReadTokens = usage.CacheReadTokens,
                    CacheWriteTokens = usage.CacheWriteTokens,
                    DurationSeconds = genMeta?.DurationSeconds ?? 0,
                    FirstTokenSeconds = genMeta?.FirstTokenSeconds,
                    ConversationId = convId,
                    Workspace = workspaceHint
                });
            });
        }
        catch
        {
            // 任何平台缺失原生 sqlite3 动态库或锁争用均静默安全降级，绝不影响主流程
        }
        finally
        {
            if (db != IntPtr.Zero)
            {
                try { NativeSqlite.Close(db); } catch { }
            }
        }
        return results;
    }

    /// <summary>
    /// 只读读取 conversation_summaries.db 建立 conversation_id -> workspace 映射
    /// </summary>
    public static Dictionary<string, string> ReadWorkspaceSummaryMap(string antigravityRootDir)
    {
        var map = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        string summaryDb = Path.Combine(antigravityRootDir, "conversation_summaries.db");
        if (!File.Exists(summaryDb)) return map;

        IntPtr db = IntPtr.Zero;
        try
        {
            if (NativeSqlite.OpenReadOnly(summaryDb, out db) != SQLITE_OK || db == IntPtr.Zero)
                return map;

            NativeSqlite.QueryTwoStrings(db, "SELECT conversation_id, workspace_uris FROM conversation_summaries", (cid, uriRaw) =>
            {
                if (string.IsNullOrWhiteSpace(cid) || string.IsNullOrWhiteSpace(uriRaw)) return;
                string cleaned = ExtractFirstWorkspacePath(uriRaw);
                if (!string.IsNullOrEmpty(cleaned))
                    map[cid.Trim()] = cleaned;
            });
        }
        catch { }
        finally
        {
            if (db != IntPtr.Zero)
            {
                try { NativeSqlite.Close(db); } catch { }
            }
        }
        return map;
    }

    /// <summary>
    /// 发现 Swarm 多代理成员记录（brain/*/.system_generated/swarm/members.json）以统计子代理会话 ID
    /// </summary>
    public static HashSet<string> DiscoverSwarmWorkerConversationIds(string brainDir)
    {
        var ids = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        if (!Directory.Exists(brainDir)) return ids;

        try
        {
            foreach (string convDir in Directory.EnumerateDirectories(brainDir))
            {
                string membersFile = Path.Combine(convDir, ".system_generated", "swarm", "members.json");
                if (!File.Exists(membersFile)) continue;
                try
                {
                    using var doc = JsonDocument.Parse(File.ReadAllText(membersFile));
                    if (doc.RootElement.ValueKind == JsonValueKind.Array)
                    {
                        foreach (var m in doc.RootElement.EnumerateArray())
                        {
                            if (m.TryGetProperty("conversationId", out var cidEl) && cidEl.ValueKind == JsonValueKind.String)
                            {
                                string? cid = cidEl.GetString();
                                if (!string.IsNullOrWhiteSpace(cid)) ids.Add(cid.Trim());
                            }
                        }
                    }
                    else if (doc.RootElement.TryGetProperty("members", out var arr) && arr.ValueKind == JsonValueKind.Array)
                    {
                        foreach (var m in arr.EnumerateArray())
                        {
                            if (m.TryGetProperty("conversationId", out var cidEl) && cidEl.ValueKind == JsonValueKind.String)
                            {
                                string? cid = cidEl.GetString();
                                if (!string.IsNullOrWhiteSpace(cid)) ids.Add(cid.Trim());
                            }
                        }
                    }
                }
                catch { }
            }
        }
        catch { }
        return ids;
    }

    private static string ExtractFirstWorkspacePath(string raw)
    {
        string s = raw.Trim();
        if (s.StartsWith('[') && s.EndsWith(']'))
        {
            try
            {
                using var doc = JsonDocument.Parse(s);
                foreach (var item in doc.RootElement.EnumerateArray())
                {
                    if (item.ValueKind == JsonValueKind.String && !string.IsNullOrWhiteSpace(item.GetString()))
                    {
                        s = item.GetString()!;
                        break;
                    }
                }
            }
            catch { }
        }
        if (s.StartsWith("file:///", StringComparison.OrdinalIgnoreCase))
        {
            if (Uri.TryCreate(s, UriKind.Absolute, out var fileUri))
                s = fileUri.LocalPath;
            else
                s = Uri.UnescapeDataString(OperatingSystem.IsWindows() ? s[8..] : s[7..]);
        }
        return s.Trim();
    }

    // ==================== 零依赖 Protobuf Wire 解码器（供单测直接调用） ====================

    public static AntigravityProtoUsage? DecodeUsageProto(ReadOnlySpan<byte> buf)
    {
        if (buf.IsEmpty) return null;
        bool sawAny = false;
        long input = 0, cacheWrite = 0, cacheRead = 0, thinking = 0;
        long? rawCombinedOut = null, respOut = null;

        int offset = 0;
        while (TryReadField(buf, ref offset, out uint fn, out int wt, out ulong varint, out ReadOnlySpan<byte> bytes))
        {
            if (wt != 0) continue;
            long val = SafeTokenCount(varint);
            switch (fn)
            {
                case 2: sawAny = true; input = val; break;
                case 3: sawAny = true; rawCombinedOut = val; break;
                case 4: sawAny = true; cacheWrite = val; break;
                case 5: sawAny = true; cacheRead = val; break;
                case 9: sawAny = true; thinking = val; break;
                case 10: sawAny = true; respOut = val; break;
            }
        }

        if (!sawAny) return null;
        // 零双计不变式：f3 = f9 (thinking) + f10 (response_output)
        long output = respOut ?? Math.Max(0, (rawCombinedOut ?? 0) - thinking);
        return new AntigravityProtoUsage(input, output, thinking, cacheRead, cacheWrite);
    }

    public static AntigravityStepMeta DecodeStepMetadata(ReadOnlySpan<byte> buf)
    {
        DateTimeOffset? ts = null;
        AntigravityProtoUsage? usage = null;
        int offset = 0;
        while (TryReadField(buf, ref offset, out uint fn, out int wt, out _, out ReadOnlySpan<byte> bytes))
        {
            if (wt != 2) continue;
            if (fn == 1) ts ??= DecodeProtoTimestamp(bytes);
            else if (fn == 9) usage ??= DecodeUsageProto(bytes);
        }
        return new AntigravityStepMeta(ts, usage);
    }

    public static AntigravityGenMeta DecodeGenMetadata(ReadOnlySpan<byte> buf)
    {
        var steps = new List<int>();
        string? respModel = null;
        AntigravityProtoUsage? usage = null;
        double? ttftSec = null;
        double? durSec = null;

        int offset = 0;
        while (TryReadField(buf, ref offset, out uint fn, out int wt, out ulong varint, out ReadOnlySpan<byte> bytes))
        {
            if (fn == 2 && wt == 0 && varint <= int.MaxValue)
            {
                steps.Add((int)varint);
            }
            else if (fn == 2 && wt == 2)
            {
                int p = 0;
                while (TryReadVarint(bytes, ref p, out ulong v))
                {
                    if (v <= int.MaxValue) steps.Add((int)v);
                }
            }
            else if (fn == 1 && wt == 2)
            {
                int innerOff = 0;
                while (TryReadField(bytes, ref innerOff, out uint ifn, out int iwt, out _, out ReadOnlySpan<byte> ibytes))
                {
                    if (iwt != 2) continue;
                    switch (ifn)
                    {
                        case 4:
                            usage ??= DecodeUsageProto(ibytes);
                            break;
                        case 11:
                            ttftSec ??= DecodeProtoDurationSec(ibytes);
                            break;
                        case 12:
                            durSec ??= DecodeProtoDurationSec(ibytes);
                            break;
                        case 19:
                            string s = Encoding.UTF8.GetString(ibytes).Trim();
                            if (!string.IsNullOrEmpty(s)) respModel = s;
                            break;
                    }
                }
            }
        }

        return new AntigravityGenMeta(steps, respModel, usage, ttftSec, durSec);
    }

    private static DateTimeOffset? DecodeProtoTimestamp(ReadOnlySpan<byte> buf)
    {
        long seconds = 0;
        long nanos = 0;
        int off = 0;
        while (TryReadField(buf, ref off, out uint fn, out int wt, out ulong v, out _))
        {
            if (wt != 0) continue;
            if (fn == 1 && v <= MAX_POSITIVE_INT64) seconds = (long)v;
            else if (fn == 2 && v < 1_000_000_000) nanos = (long)v;
        }
        if (seconds <= 1_000_000_000 || seconds > 4_102_444_800) return null;
        return DateTimeOffset.FromUnixTimeSeconds(seconds).AddTicks(nanos / 100);
    }

    private static double? DecodeProtoDurationSec(ReadOnlySpan<byte> buf)
    {
        long seconds = 0;
        long nanos = 0;
        int off = 0;
        while (TryReadField(buf, ref off, out uint fn, out int wt, out ulong v, out _))
        {
            if (wt != 0) continue;
            if (fn == 1 && v <= 86400) seconds = (long)v;
            else if (fn == 2 && v < 1_000_000_000) nanos = (long)v;
        }
        double total = seconds + nanos / 1_000_000_000.0;
        return total > 0 ? Math.Round(total, 2) : null;
    }

    private static long SafeTokenCount(ulong val) => val > MAX_POSITIVE_INT64 ? 0 : (long)val;

    private static bool TryReadVarint(ReadOnlySpan<byte> buf, ref int offset, out ulong result)
    {
        result = 0;
        if (offset >= buf.Length) return false;
        for (int i = 0; i < 10; i++)
        {
            if (offset >= buf.Length) return false;
            byte b = buf[offset++];
            if (i == 9)
            {
                if (b > 0x01) return false;
                result |= (ulong)b << 63;
                return true;
            }
            result |= (ulong)(b & 0x7F) << (i * 7);
            if ((b & 0x80) == 0) return true;
        }
        return false;
    }

    private static bool TryReadField(
        ReadOnlySpan<byte> buf,
        ref int offset,
        out uint fieldNumber,
        out int wireType,
        out ulong varintValue,
        out ReadOnlySpan<byte> bytesValue)
    {
        fieldNumber = 0;
        wireType = 0;
        varintValue = 0;
        bytesValue = default;

        if (!TryReadVarint(buf, ref offset, out ulong tag)) return false;
        ulong fn64 = tag >> 3;
        wireType = (int)(tag & 0x07);
        if (fn64 == 0 || fn64 > uint.MaxValue) return false;
        fieldNumber = (uint)fn64;

        switch (wireType)
        {
            case 0:
                return TryReadVarint(buf, ref offset, out varintValue);
            case 1:
                if (offset + 8 > buf.Length) return false;
                offset += 8;
                return true;
            case 2:
                if (!TryReadVarint(buf, ref offset, out ulong len64) || len64 > (ulong)(buf.Length - offset))
                    return false;
                int len = (int)len64;
                bytesValue = buf.Slice(offset, len);
                offset += len;
                return true;
            case 5:
                if (offset + 4 > buf.Length) return false;
                offset += 4;
                return true;
            default:
                return false;
        }
    }

    // ==================== 跨平台系统原生 SQLite3 只读 P/Invoke ====================

    private static class NativeSqlite
    {
        public static int OpenReadOnly(string path, out IntPtr db)
        {
            int flags = SQLITE_OPEN_READONLY | SQLITE_OPEN_NOMUTEX;
            int rc = OperatingSystem.IsWindows()
                ? Win.sqlite3_open_v2(path, out db, flags, null)
                : Unix.sqlite3_open_v2(path, out db, flags, null);
            if (rc == SQLITE_OK && db != IntPtr.Zero)
            {
                try
                {
                    if (OperatingSystem.IsWindows()) Win.sqlite3_busy_timeout(db, 1500);
                    else Unix.sqlite3_busy_timeout(db, 1500);
                }
                catch { }
            }
            return rc;
        }

        public static void Close(IntPtr db)
        {
            if (OperatingSystem.IsWindows()) Win.sqlite3_close_v2(db);
            else Unix.sqlite3_close_v2(db);
        }

        public static void QueryBlobs(IntPtr db, string sql, Action<byte[]> onRow)
        {
            if (!Prepare(db, sql, out IntPtr stmt)) return;
            try
            {
                while (Step(stmt) == SQLITE_ROW)
                {
                    byte[]? data = ReadBlob(stmt, 0);
                    if (data != null && data.Length > 0) onRow(data);
                }
            }
            finally { FinalizeStmt(stmt); }
        }

        public static void QueryStepRows(IntPtr db, string sql, Action<int, byte[]?> onRow)
        {
            if (!Prepare(db, sql, out IntPtr stmt)) return;
            try
            {
                while (Step(stmt) == SQLITE_ROW)
                {
                    int idx = (int)ReadInt64(stmt, 0);
                    byte[]? blob = ReadBlob(stmt, 1);
                    onRow(idx, blob);
                }
            }
            finally { FinalizeStmt(stmt); }
        }

        public static void QueryTwoStrings(IntPtr db, string sql, Action<string?, string?> onRow)
        {
            if (!Prepare(db, sql, out IntPtr stmt)) return;
            try
            {
                while (Step(stmt) == SQLITE_ROW)
                {
                    onRow(ReadText(stmt, 0), ReadText(stmt, 1));
                }
            }
            finally { FinalizeStmt(stmt); }
        }

        private static bool Prepare(IntPtr db, string sql, out IntPtr stmt)
        {
            int rc = OperatingSystem.IsWindows()
                ? Win.sqlite3_prepare_v2(db, sql, -1, out stmt, IntPtr.Zero)
                : Unix.sqlite3_prepare_v2(db, sql, -1, out stmt, IntPtr.Zero);
            return rc == SQLITE_OK && stmt != IntPtr.Zero;
        }

        private static int Step(IntPtr stmt) => OperatingSystem.IsWindows() ? Win.sqlite3_step(stmt) : Unix.sqlite3_step(stmt);
        private static void FinalizeStmt(IntPtr stmt) { if (OperatingSystem.IsWindows()) Win.sqlite3_finalize(stmt); else Unix.sqlite3_finalize(stmt); }
        private static long ReadInt64(IntPtr stmt, int col) => OperatingSystem.IsWindows() ? Win.sqlite3_column_int64(stmt, col) : Unix.sqlite3_column_int64(stmt, col);

        private static byte[]? ReadBlob(IntPtr stmt, int col)
        {
            // 按 SQLite C API 规范，先取 sqlite3_column_blob 再取 sqlite3_column_bytes
            IntPtr ptr = OperatingSystem.IsWindows() ? Win.sqlite3_column_blob(stmt, col) : Unix.sqlite3_column_blob(stmt, col);
            if (ptr == IntPtr.Zero) return null;
            int len = OperatingSystem.IsWindows() ? Win.sqlite3_column_bytes(stmt, col) : Unix.sqlite3_column_bytes(stmt, col);
            if (len <= 0 || len > 16 * 1024 * 1024) return null;
            byte[] buf = new byte[len];
            Marshal.Copy(ptr, buf, 0, len);
            return buf;
        }

        private static string? ReadText(IntPtr stmt, int col)
        {
            IntPtr ptr = OperatingSystem.IsWindows() ? Win.sqlite3_column_text(stmt, col) : Unix.sqlite3_column_text(stmt, col);
            return ptr == IntPtr.Zero ? null : Marshal.PtrToStringUTF8(ptr);
        }

        private static class Win
        {
            private const string Dll = "winsqlite3.dll";
            [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
            public static extern int sqlite3_open_v2([MarshalAs(UnmanagedType.LPUTF8Str)] string filename, out IntPtr ppDb, int flags, [MarshalAs(UnmanagedType.LPUTF8Str)] string? zVfs);
            [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
            public static extern int sqlite3_busy_timeout(IntPtr db, int ms);
            [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
            public static extern int sqlite3_close_v2(IntPtr db);
            [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
            public static extern int sqlite3_prepare_v2(IntPtr db, [MarshalAs(UnmanagedType.LPUTF8Str)] string zSql, int nByte, out IntPtr ppStmt, IntPtr pzTail);
            [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
            public static extern int sqlite3_step(IntPtr stmt);
            [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
            public static extern int sqlite3_finalize(IntPtr stmt);
            [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
            public static extern long sqlite3_column_int64(IntPtr stmt, int iCol);
            [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
            public static extern IntPtr sqlite3_column_blob(IntPtr stmt, int iCol);
            [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
            public static extern IntPtr sqlite3_column_text(IntPtr stmt, int iCol);
            [DllImport(Dll, CallingConvention = CallingConvention.Winapi)]
            public static extern int sqlite3_column_bytes(IntPtr stmt, int iCol);
        }

        private static class Unix
        {
            private const string Dll = "sqlite3";
            [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
            public static extern int sqlite3_open_v2([MarshalAs(UnmanagedType.LPUTF8Str)] string filename, out IntPtr ppDb, int flags, [MarshalAs(UnmanagedType.LPUTF8Str)] string? zVfs);
            [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
            public static extern int sqlite3_busy_timeout(IntPtr db, int ms);
            [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
            public static extern int sqlite3_close_v2(IntPtr db);
            [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
            public static extern int sqlite3_prepare_v2(IntPtr db, [MarshalAs(UnmanagedType.LPUTF8Str)] string zSql, int nByte, out IntPtr ppStmt, IntPtr pzTail);
            [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
            public static extern int sqlite3_step(IntPtr stmt);
            [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
            public static extern int sqlite3_finalize(IntPtr stmt);
            [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
            public static extern long sqlite3_column_int64(IntPtr stmt, int iCol);
            [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
            public static extern IntPtr sqlite3_column_blob(IntPtr stmt, int iCol);
            [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
            public static extern IntPtr sqlite3_column_text(IntPtr stmt, int iCol);
            [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
            public static extern int sqlite3_column_bytes(IntPtr stmt, int iCol);
        }
    }
}
