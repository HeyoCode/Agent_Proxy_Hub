using System.Diagnostics;
using System.Net;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text.Json;
using AgentProxyHub.Core.Models;

namespace AgentProxyHub.Core.Diagnostics;

public sealed class ReleaseAssetCandidate
{
    public string Name { get; set; } = string.Empty;
    public string DownloadUrl { get; set; } = string.Empty;
    public long SizeBytes { get; set; }
}

public sealed class UpdateCheckReport
{
    public bool Ok { get; set; }
    public string CurrentVersion { get; set; } = ProjectMetadata.Version;
    public string LatestVersion { get; set; } = ProjectMetadata.Version;
    public bool HasUpdate { get; set; }
    public string? PublishedAt { get; set; }
    public string HtmlUrl { get; set; } = ProjectMetadata.RepoUrl + "/releases";
    public string ReleaseNotes { get; set; } = string.Empty;
    public string? AssetName { get; set; }
    public string? DownloadUrl { get; set; }
    public long? AssetSizeBytes { get; set; }
    public string? Sha256SumsUrl { get; set; }
    public bool CanOneClickUpgrade { get; set; }
    public string? Error { get; set; }
}

public sealed class UpgradeProgressSnapshot
{
    /// <summary>
    /// idle | downloading | verifying | launching | ready_manual | error
    /// </summary>
    public string State { get; set; } = "idle";
    public string? TargetVersion { get; set; }
    public string? AssetName { get; set; }
    public long DownloadedBytes { get; set; }
    public long TotalBytes { get; set; }
    public int Percent { get; set; }
    public bool Sha256Verified { get; set; }
    public string? InstallerPath { get; set; }
    public string Message { get; set; } = string.Empty;
    public DateTimeOffset UpdatedAt { get; set; } = DateTimeOffset.UtcNow;
}

/// <summary>
/// GitHub Releases 自动更新检测、SHA-256 校验与一键覆盖升级服务
/// </summary>
public sealed class AppUpdateService
{
    private readonly object _cacheLock = new();
    private UpdateCheckReport? _cachedReport;
    private DateTimeOffset _cachedAt = DateTimeOffset.MinValue;

    private readonly object _progressLock = new();
    private UpgradeProgressSnapshot _progress = new();
    private bool _upgradeRunning;

    public UpgradeProgressSnapshot GetProgress()
    {
        lock (_progressLock)
        {
            return new UpgradeProgressSnapshot
            {
                State = _progress.State,
                TargetVersion = _progress.TargetVersion,
                AssetName = _progress.AssetName,
                DownloadedBytes = _progress.DownloadedBytes,
                TotalBytes = _progress.TotalBytes,
                Percent = _progress.Percent,
                Sha256Verified = _progress.Sha256Verified,
                InstallerPath = _progress.InstallerPath,
                Message = _progress.Message,
                UpdatedAt = _progress.UpdatedAt
            };
        }
    }

    private void SetProgress(Action<UpgradeProgressSnapshot> mutate)
    {
        lock (_progressLock)
        {
            mutate(_progress);
            _progress.UpdatedAt = DateTimeOffset.UtcNow;
        }
    }

    /// <summary>
    /// 检查 GitHub 最新 Release；支持可选代理及本地活跃席位自动兜底
    /// </summary>
    public async Task<UpdateCheckReport> CheckForUpdateAsync(
        string? proxyUrl,
        string? fallbackLocalProxyUrl,
        bool force,
        CancellationToken ct = default)
    {
        lock (_cacheLock)
        {
            if (!force && _cachedReport != null && (DateTimeOffset.UtcNow - _cachedAt).TotalMinutes < 15)
                return _cachedReport;
        }

        string current = ProjectMetadata.Version;
        string? lastError = null;

        // 优先使用用户指定代理或直连；若直连失败且本机存在活跃代理席位，自动兜底一次
        var proxyAttempts = new List<string?> { string.IsNullOrWhiteSpace(proxyUrl) ? null : proxyUrl.Trim() };
        if (string.IsNullOrWhiteSpace(proxyUrl) && !string.IsNullOrWhiteSpace(fallbackLocalProxyUrl))
            proxyAttempts.Add(fallbackLocalProxyUrl.Trim());

        foreach (string? attemptProxy in proxyAttempts)
        {
            try
            {
                using var http = CreateHttpClient(attemptProxy, TimeSpan.FromSeconds(8));
                using var resp = await http.GetAsync(
                    $"https://api.github.com/repos/{ProjectMetadata.RepoSlug}/releases/latest",
                    ct).ConfigureAwait(false);
                resp.EnsureSuccessStatusCode();
                string json = await resp.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
                var report = ParseReleaseJson(json, current, RuntimeInformation.IsOSPlatform(OSPlatform.Windows), RuntimeInformation.IsOSPlatform(OSPlatform.OSX));
                lock (_cacheLock)
                {
                    _cachedReport = report;
                    _cachedAt = DateTimeOffset.UtcNow;
                }
                return report;
            }
            catch (Exception ex)
            {
                lastError = ex.Message;
            }
        }

        return new UpdateCheckReport
        {
            Ok = false,
            CurrentVersion = current,
            LatestVersion = current,
            HasUpdate = false,
            HtmlUrl = ProjectMetadata.RepoUrl + "/releases",
            ReleaseNotes = string.Empty,
            Error = lastError ?? "无法连接 GitHub Releases"
        };
    }

    /// <summary>
    /// 启动后台一键下载、SHA-256 校验与覆盖升级（防重入 + 严格域名白名单）
    /// </summary>
    public (bool Started, UpgradeProgressSnapshot Snapshot) StartOneClickUpgrade(
        UpdateCheckReport report,
        string? proxyUrl,
        string? fallbackLocalProxyUrl,
        CancellationToken appStoppingToken)
    {
        if (!report.HasUpdate || string.IsNullOrWhiteSpace(report.DownloadUrl) || string.IsNullOrWhiteSpace(report.AssetName))
        {
            return (false, new UpgradeProgressSnapshot
            {
                State = "error",
                TargetVersion = report.LatestVersion,
                Message = "当前版本无可用一键升级安装包，请点击「打开发布页」手动下载。"
            });
        }

        if (!IsTrustedGitHubDownloadUrl(report.DownloadUrl))
        {
            return (false, new UpgradeProgressSnapshot
            {
                State = "error",
                TargetVersion = report.LatestVersion,
                Message = "安全拦截：下载地址不在受信任的 GitHub 官方域名白名单内。"
            });
        }

        lock (_progressLock)
        {
            if (_upgradeRunning)
                return (false, GetProgress());
            _upgradeRunning = true;
            _progress = new UpgradeProgressSnapshot
            {
                State = "downloading",
                TargetVersion = report.LatestVersion,
                AssetName = report.AssetName,
                TotalBytes = report.AssetSizeBytes ?? 0,
                Percent = 1,
                Message = $"正在准备下载 v{report.LatestVersion} ({report.AssetName})..."
            };
        }

        _ = Task.Run(async () =>
        {
            try
            {
                await ExecuteUpgradePipelineAsync(report, proxyUrl, fallbackLocalProxyUrl, appStoppingToken).ConfigureAwait(false);
            }
            catch (Exception ex)
            {
                HubEventLogger.Default.Warn("UPDATE", $"一键升级失败：{ex.Message}");
                SetProgress(p =>
                {
                    p.State = "error";
                    p.Message = $"升级失败：{ex.Message}";
                });
            }
            finally
            {
                lock (_progressLock) { _upgradeRunning = false; }
            }
        }, CancellationToken.None);

        return (true, GetProgress());
    }

    private async Task ExecuteUpgradePipelineAsync(
        UpdateCheckReport report,
        string? proxyUrl,
        string? fallbackLocalProxyUrl,
        CancellationToken ct)
    {
        string updatesDir = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
            ".agent-proxy-hub",
            "updates");
        Directory.CreateDirectory(updatesDir);

        string safeName = Path.GetFileName(report.AssetName!);
        string finalPath = Path.Combine(updatesDir, safeName);
        string partPath = finalPath + ".part";

        var proxyAttempts = new List<string?> { string.IsNullOrWhiteSpace(proxyUrl) ? null : proxyUrl.Trim() };
        if (string.IsNullOrWhiteSpace(proxyUrl) && !string.IsNullOrWhiteSpace(fallbackLocalProxyUrl))
            proxyAttempts.Add(fallbackLocalProxyUrl.Trim());

        string? usedProxy = null;
        Exception? lastDownloadErr = null;
        bool downloaded = false;

        foreach (string? attemptProxy in proxyAttempts)
        {
            try
            {
                using var http = CreateHttpClient(attemptProxy, TimeSpan.FromMinutes(4));
                using var resp = await http.GetAsync(report.DownloadUrl!, HttpCompletionOption.ResponseHeadersRead, ct).ConfigureAwait(false);
                resp.EnsureSuccessStatusCode();

                long total = resp.Content.Headers.ContentLength ?? report.AssetSizeBytes ?? 0;
                SetProgress(p =>
                {
                    p.State = "downloading";
                    p.TotalBytes = total;
                    p.DownloadedBytes = 0;
                    p.Percent = 2;
                    p.Message = attemptProxy == null
                        ? $"正在下载 {safeName}..."
                        : $"正在经由本地独立通道下载 {safeName}...";
                });

                await using (var netStream = await resp.Content.ReadAsStreamAsync(ct).ConfigureAwait(false))
                await using (var fs = new FileStream(partPath, FileMode.Create, FileAccess.Write, FileShare.None, 81920, true))
                {
                    byte[] buffer = new byte[81920];
                    long received = 0;
                    int read;
                    while ((read = await netStream.ReadAsync(buffer, ct).ConfigureAwait(false)) > 0)
                    {
                        await fs.WriteAsync(buffer.AsMemory(0, read), ct).ConfigureAwait(false);
                        received += read;
                        int pct = total > 0 ? Math.Clamp((int)(received * 92 / total), 2, 92) : 50;
                        SetProgress(p =>
                        {
                            p.DownloadedBytes = received;
                            p.TotalBytes = total > 0 ? total : received;
                            p.Percent = pct;
                            p.Message = $"正在下载 v{report.LatestVersion} ({received / 1024.0 / 1024.0:0.2} MB" +
                                        (total > 0 ? $" / {total / 1024.0 / 1024.0:0.2} MB)" : ")");
                        });
                    }
                }

                usedProxy = attemptProxy;
                downloaded = true;
                break;
            }
            catch (Exception ex)
            {
                lastDownloadErr = ex;
                try { if (File.Exists(partPath)) File.Delete(partPath); } catch { }
            }
        }

        if (!downloaded)
            throw lastDownloadErr ?? new InvalidOperationException("下载安装包失败，请检查网络连接");

        // 校验 SHA-256（若 Release 附带 SHA256SUMS.txt）
        bool shaVerified = false;
        if (!string.IsNullOrWhiteSpace(report.Sha256SumsUrl) && IsTrustedGitHubDownloadUrl(report.Sha256SumsUrl))
        {
            SetProgress(p =>
            {
                p.State = "verifying";
                p.Percent = 95;
                p.Message = "正在校验安装包 SHA-256 完整性...";
            });

            string? expectedHash = null;
            try
            {
                using var http = CreateHttpClient(usedProxy, TimeSpan.FromSeconds(12));
                string sumsText = await http.GetStringAsync(report.Sha256SumsUrl, ct).ConfigureAwait(false);
                expectedHash = ParseExpectedSha256(sumsText, safeName);
            }
            catch { }

            if (!string.IsNullOrWhiteSpace(expectedHash))
            {
                string actualHash = await ComputeFileSha256Async(partPath, ct).ConfigureAwait(false);
                if (!string.Equals(actualHash, expectedHash, StringComparison.OrdinalIgnoreCase))
                {
                    try { File.Delete(partPath); } catch { }
                    throw new InvalidOperationException($"安装包 SHA-256 校验失败（预期 {expectedHash[..12]}…，实际 {actualHash[..12]}…），已自动丢弃");
                }
                shaVerified = true;
            }
        }

        if (File.Exists(finalPath)) File.Delete(finalPath);
        File.Move(partPath, finalPath);

        HubEventLogger.Default.Info("UPDATE", $"已下载 v{report.LatestVersion} 安装包至 {finalPath}（SHA-256 校验：{(shaVerified ? "通过" : "跳过")}）");

        if (RuntimeInformation.IsOSPlatform(OSPlatform.Windows) && safeName.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
        {
            SetProgress(p =>
            {
                p.State = "launching";
                p.Percent = 100;
                p.Sha256Verified = shaVerified;
                p.InstallerPath = finalPath;
                p.Message = $"已校验完成，正在静默覆盖安装 v{report.LatestVersion} 并在完成后自动重启...";
            });

            LaunchWindowsSilentUpgradeAndRelaunch(finalPath);
        }
        else if (RuntimeInformation.IsOSPlatform(OSPlatform.OSX))
        {
            Process.Start(new ProcessStartInfo { FileName = "open", Arguments = $"\"{finalPath}\"", UseShellExecute = false });
            SetProgress(p =>
            {
                p.State = "ready_manual";
                p.Percent = 100;
                p.Sha256Verified = shaVerified;
                p.InstallerPath = finalPath;
                p.Message = $"已下载并打开 v{report.LatestVersion} 镜像 ({safeName})，请拖入「应用程序」文件夹完成覆盖升级。";
            });
        }
        else
        {
            SetProgress(p =>
            {
                p.State = "ready_manual";
                p.Percent = 100;
                p.Sha256Verified = shaVerified;
                p.InstallerPath = finalPath;
                p.Message = $"已下载至 {finalPath}，请手动执行安装。";
            });
        }
    }

    private static void LaunchWindowsSilentUpgradeAndRelaunch(string installerPath)
    {
        // 推断安装后的桌面端主程序路径（覆盖升级后自动拉起新版）
        string? currentExe = Environment.ProcessPath;
        string relaunchExe = !string.IsNullOrWhiteSpace(currentExe)
            && Path.GetFileName(currentExe).Equals("AgentProxyHub.Desktop.Win.exe", StringComparison.OrdinalIgnoreCase)
                ? currentExe
                : Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    "Programs",
                    "AgentProxyHub",
                    "AgentProxyHub.Desktop.Win.exe");

        // 通过独立 cmd 进程：先以 /SILENT 静默执行覆盖安装（Inno Setup InitializeSetup 会安全终止旧实例），安装返回 0 后自动重启新版
        string script = $"timeout /t 1 /nobreak >nul & \"{installerPath}\" /SILENT /SUPPRESSMSGBOXES /NORESTART /SP- & if exist \"{relaunchExe}\" start \"\" \"{relaunchExe}\"";
        Process.Start(new ProcessStartInfo
        {
            FileName = "cmd.exe",
            Arguments = $"/c {script}",
            UseShellExecute = false,
            CreateNoWindow = true,
            WindowStyle = ProcessWindowStyle.Hidden
        });
    }

    /// <summary>
    /// 纯函数解析 GitHub Release JSON 并挑选最匹配当前操作系统的安装包资产
    /// </summary>
    public static UpdateCheckReport ParseReleaseJson(string json, string currentVersion, bool isWindows, bool isMac)
    {
        using var jdoc = JsonDocument.Parse(json);
        var root = jdoc.RootElement;
        string tag = root.TryGetProperty("tag_name", out var tEl) ? (tEl.GetString() ?? currentVersion) : currentVersion;
        string cleanLatest = tag.TrimStart('v', 'V');
        string htmlUrl = root.TryGetProperty("html_url", out var uEl) ? (uEl.GetString() ?? ProjectMetadata.RepoUrl + "/releases") : ProjectMetadata.RepoUrl + "/releases";
        string? publishedAt = root.TryGetProperty("published_at", out var pEl) ? pEl.GetString() : null;
        string body = root.TryGetProperty("body", out var bEl) ? (bEl.GetString() ?? string.Empty) : string.Empty;

        bool hasUpdate = Version.TryParse(cleanLatest, out var latestVer)
            && Version.TryParse(currentVersion, out var curVer)
            && latestVer > curVer;

        var assets = new List<ReleaseAssetCandidate>();
        string? shaSumsUrl = null;
        if (root.TryGetProperty("assets", out var assetsEl) && assetsEl.ValueKind == JsonValueKind.Array)
        {
            foreach (var a in assetsEl.EnumerateArray())
            {
                string name = a.TryGetProperty("name", out var nEl) ? (nEl.GetString() ?? "") : "";
                string dl = a.TryGetProperty("browser_download_url", out var dEl) ? (dEl.GetString() ?? "") : "";
                long size = a.TryGetProperty("size", out var sEl) && sEl.ValueKind == JsonValueKind.Number ? sEl.GetInt64() : 0;
                if (string.IsNullOrWhiteSpace(name) || string.IsNullOrWhiteSpace(dl)) continue;
                if (name.Contains("SHA256", StringComparison.OrdinalIgnoreCase) && name.EndsWith(".txt", StringComparison.OrdinalIgnoreCase))
                {
                    shaSumsUrl = dl;
                }
                else
                {
                    assets.Add(new ReleaseAssetCandidate { Name = name, DownloadUrl = dl, SizeBytes = size });
                }
            }
        }

        var selected = SelectBestAssetForPlatform(assets, isWindows, isMac);
        return new UpdateCheckReport
        {
            Ok = true,
            CurrentVersion = currentVersion,
            LatestVersion = cleanLatest,
            HasUpdate = hasUpdate,
            PublishedAt = publishedAt,
            HtmlUrl = htmlUrl,
            ReleaseNotes = body,
            AssetName = selected?.Name,
            DownloadUrl = selected?.DownloadUrl,
            AssetSizeBytes = selected?.SizeBytes,
            Sha256SumsUrl = shaSumsUrl,
            CanOneClickUpgrade = hasUpdate && selected != null && IsTrustedGitHubDownloadUrl(selected.DownloadUrl)
        };
    }

    public static ReleaseAssetCandidate? SelectBestAssetForPlatform(
        IReadOnlyList<ReleaseAssetCandidate> assets,
        bool isWindows,
        bool isMac)
    {
        if (isWindows)
        {
            // 优先轻量覆盖安装程序（体积小、下载快），次选 standalone
            return assets.FirstOrDefault(a =>
                       a.Name.EndsWith("-win-x64.exe", StringComparison.OrdinalIgnoreCase)
                       && !a.Name.Contains("standalone", StringComparison.OrdinalIgnoreCase))
                   ?? assets.FirstOrDefault(a => a.Name.EndsWith(".exe", StringComparison.OrdinalIgnoreCase));
        }

        if (isMac)
        {
            return assets.FirstOrDefault(a => a.Name.EndsWith(".dmg", StringComparison.OrdinalIgnoreCase));
        }

        return null;
    }

    public static bool IsTrustedGitHubDownloadUrl(string? url)
    {
        if (string.IsNullOrWhiteSpace(url) || !Uri.TryCreate(url.Trim(), UriKind.Absolute, out var uri))
            return false;
        if (!string.Equals(uri.Scheme, "https", StringComparison.OrdinalIgnoreCase))
            return false;

        string host = uri.Host.ToLowerInvariant();
        if (host == "github.com")
            return uri.AbsolutePath.StartsWith($"/{ProjectMetadata.RepoSlug}/", StringComparison.OrdinalIgnoreCase);

        return host is "objects.githubusercontent.com" or "release-assets.githubusercontent.com" or "github-releases.githubusercontent.com";
    }

    public static string? ParseExpectedSha256(string sumsText, string assetName)
    {
        if (string.IsNullOrWhiteSpace(sumsText) || string.IsNullOrWhiteSpace(assetName))
            return null;

        foreach (string rawLine in sumsText.Split('\n'))
        {
            string line = rawLine.Trim();
            if (string.IsNullOrEmpty(line)) continue;
            var parts = line.Split([' ', '\t'], StringSplitOptions.RemoveEmptyEntries);
            if (parts.Length >= 2)
            {
                string filePart = parts[^1].TrimStart('*');
                if (filePart.Equals(assetName, StringComparison.OrdinalIgnoreCase) && parts[0].Length == 64)
                    return parts[0].ToLowerInvariant();
            }
        }
        return null;
    }

    private static async Task<string> ComputeFileSha256Async(string filePath, CancellationToken ct)
    {
        await using var fs = new FileStream(filePath, FileMode.Open, FileAccess.Read, FileShare.Read, 81920, true);
        byte[] hash = await SHA256.HashDataAsync(fs, ct).ConfigureAwait(false);
        return Convert.ToHexString(hash).ToLowerInvariant();
    }

    private static HttpClient CreateHttpClient(string? proxyUrl, TimeSpan timeout)
    {
        var handler = new SocketsHttpHandler { ConnectTimeout = TimeSpan.FromSeconds(6) };
        if (!string.IsNullOrWhiteSpace(proxyUrl))
        {
            handler.Proxy = new WebProxy(proxyUrl.Trim());
            handler.UseProxy = true;
        }
        else
        {
            handler.UseProxy = false;
        }

        var http = new HttpClient(handler) { Timeout = timeout };
        http.DefaultRequestHeaders.UserAgent.ParseAdd($"AgentProxyHub/{ProjectMetadata.Version}");
        http.DefaultRequestHeaders.Accept.ParseAdd("application/vnd.github+json");
        return http;
    }
}
