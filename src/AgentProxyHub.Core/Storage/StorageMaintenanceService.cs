namespace AgentProxyHub.Core.Storage;

/// <summary>
/// 本地配置目录体积统计与冗余接管备份/临时文件安全清理服务
/// （严禁删改 state.json、vault.key 与当前在用接管备份）
/// </summary>
public sealed class StorageMaintenanceService
{
    public sealed class StorageStatsDto
    {
        public string HubDir { get; set; } = string.Empty;
        public long TotalBytes { get; set; }
        public int FileCount { get; set; }
        public int TakeoverBackupCount { get; set; }
        public int TempFileCount { get; set; }
        public int LauncherFileCount { get; set; }
        public int ProfileCount { get; set; }
    }

    public sealed class StorageCleanupResult
    {
        public int RemovedFiles { get; set; }
        public long FreedBytes { get; set; }
        public string Message { get; set; } = string.Empty;
        public StorageStatsDto Stats { get; set; } = new();
    }

    private readonly string _hubDir;

    public StorageMaintenanceService(string? customUserHome = null)
    {
        if (!string.IsNullOrWhiteSpace(customUserHome))
        {
            _hubDir = Path.Combine(customUserHome, ".agent-proxy-hub");
        }
        else
        {
            string? envDir = Environment.GetEnvironmentVariable("AGENT_PROXY_HUB_HOME");
            _hubDir = !string.IsNullOrWhiteSpace(envDir)
                ? envDir.Trim()
                : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".agent-proxy-hub");
        }
    }

    public StorageStatsDto GetStorageStats()
    {
        var dto = new StorageStatsDto { HubDir = _hubDir };
        if (!Directory.Exists(_hubDir)) return dto;

        try
        {
            foreach (string file in Directory.EnumerateFiles(_hubDir, "*", SearchOption.AllDirectories))
            {
                try
                {
                    var fi = new FileInfo(file);
                    dto.TotalBytes += fi.Length;
                    dto.FileCount++;

                    string name = Path.GetFileName(file);
                    if (file.Contains("takeover-backups", StringComparison.OrdinalIgnoreCase))
                        dto.TakeoverBackupCount++;
                    if (file.Contains("launchers", StringComparison.OrdinalIgnoreCase))
                        dto.LauncherFileCount++;
                    if (name.EndsWith(".tmp", StringComparison.OrdinalIgnoreCase)
                        || name.EndsWith(".import-tmp", StringComparison.OrdinalIgnoreCase))
                    {
                        dto.TempFileCount++;
                    }
                }
                catch { }
            }

            string profilesDir = Path.Combine(_hubDir, "profiles");
            if (Directory.Exists(profilesDir))
            {
                foreach (string appDir in Directory.EnumerateDirectories(profilesDir))
                {
                    dto.ProfileCount += Directory.EnumerateDirectories(appDir).Count();
                }
            }
        }
        catch { }

        return dto;
    }

    /// <summary>
    /// 仅安全清理未在接管中的冗余备份与中断临时文件，绝不动 state.json / vault.key / profiles 用户数据
    /// </summary>
    public StorageCleanupResult CleanupRedundantFiles(IReadOnlyCollection<string> activeTakenOverSeatIds)
    {
        int removed = 0;
        long freed = 0;
        if (!Directory.Exists(_hubDir))
        {
            return new StorageCleanupResult
            {
                RemovedFiles = 0,
                FreedBytes = 0,
                Message = "配置目录尚未生成冗余文件",
                Stats = GetStorageStats()
            };
        }

        // 清理残留 .tmp / .import-tmp 临时文件（严格跳过 profiles 用户数据目录与符号链接，绝不跟随 reparse point）
        string profilesRoot = Path.GetFullPath(Path.Combine(_hubDir, "profiles"))
            .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar) + Path.DirectorySeparatorChar;
        var pathCmp = OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;
        foreach (string tmp in EnumerateManagedFilesSafe(_hubDir, profilesRoot, pathCmp))
        {
            string name = Path.GetFileName(tmp);
            if (name.EndsWith(".tmp", StringComparison.OrdinalIgnoreCase)
                || name.EndsWith(".import-tmp", StringComparison.OrdinalIgnoreCase))
            {
                TryDelete(tmp, ref removed, ref freed);
            }
        }

        // 清理当前未处于接管状态的残留历史备份（文件名形如 <seatId>.backup.json / <seatId>.json.bak / agy-run-launch.ps1.bak）
        string backupDir = Path.Combine(_hubDir, "takeover-backups");
        if (Directory.Exists(backupDir))
        {
            var activeSet = activeTakenOverSeatIds.ToHashSet(StringComparer.OrdinalIgnoreCase);
            foreach (string bak in Directory.EnumerateFiles(backupDir, "*", SearchOption.TopDirectoryOnly))
            {
                string fileName = Path.GetFileName(bak);
                if (!fileName.EndsWith(".bak", StringComparison.OrdinalIgnoreCase)
                    && !fileName.EndsWith(".backup.json", StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }

                string seatKey = ResolveSeatKeyFromBackupFileName(fileName);
                if (!activeSet.Contains(seatKey))
                {
                    TryDelete(bak, ref removed, ref freed);
                }
            }
        }

        var after = GetStorageStats();
        return new StorageCleanupResult
        {
            RemovedFiles = removed,
            FreedBytes = freed,
            Message = removed > 0
                ? $"已安全清理 {removed} 个临时/失效备份文件，释放 {(freed / 1024.0):F1} KB（已保留全部 state.json 与在用接管备份）"
                : "当前环境非常整洁，无可清理的失效备份或临时文件。",
            Stats = after
        };
    }

    private static string ResolveSeatKeyFromBackupFileName(string fileName)
    {
        string seatKey = fileName;
        foreach (string suffix in new[] { ".backup.json", ".json.bak", ".ps1.bak", ".bak" })
        {
            if (seatKey.EndsWith(suffix, StringComparison.OrdinalIgnoreCase))
            {
                seatKey = seatKey[..^suffix.Length];
                break;
            }
        }

        if (seatKey.Equals("agy-ide", StringComparison.OrdinalIgnoreCase)
            || seatKey.Equals("agy-run-launch", StringComparison.OrdinalIgnoreCase))
        {
            return "agy";
        }
        return seatKey;
    }

    private static IEnumerable<string> EnumerateManagedFilesSafe(string rootDir, string profilesRoot, StringComparison pathCmp)
    {
        var stack = new Stack<string>();
        stack.Push(rootDir);
        while (stack.Count > 0)
        {
            string current = stack.Pop();
            string[] subDirs;
            try { subDirs = Directory.GetDirectories(current); }
            catch { continue; }

            foreach (string sub in subDirs)
            {
                try
                {
                    if ((File.GetAttributes(sub) & FileAttributes.ReparsePoint) != 0)
                        continue;
                    string fullSub = Path.GetFullPath(sub).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar) + Path.DirectorySeparatorChar;
                    if (fullSub.Equals(profilesRoot, pathCmp) || fullSub.StartsWith(profilesRoot, pathCmp))
                        continue;
                    stack.Push(sub);
                }
                catch { }
            }

            string[] files;
            try { files = Directory.GetFiles(current); }
            catch { continue; }

            foreach (string file in files)
            {
                bool isLink = false;
                try { isLink = (File.GetAttributes(file) & FileAttributes.ReparsePoint) != 0; }
                catch { continue; }
                if (!isLink) yield return file;
            }
        }
    }

    private static void TryDelete(string path, ref int removed, ref long freed)
    {
        try
        {
            long len = new FileInfo(path).Length;
            File.Delete(path);
            removed++;
            freed += len;
        }
        catch { }
    }
}
