using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;
using AgentProxyHub.Core.Models;

namespace AgentProxyHub.Core.Apps;

/// <summary>
/// AI 应用无损代理接管与受控启动服务：
/// - 在不改动系统全局代理的前提下，为 Claude Code / Cursor / Antigravity / Codex 写入或还原独立端口配置
/// - 所有写操作前自动备份原始键值，保留一切无关配置；关闭接管或端口变更时可精准还原或同步
/// - Antigravity 启动器注入含 150ms 端口探活守卫：网关运行时自动走独立专线，未运行时自动直连不中断使用
/// </summary>
public sealed class AppProxyTakeoverService
{
    private const string ManagedBlockStart = "# >>> AgentProxyHub Managed Block >>>";
    private const string ManagedBlockEnd = "# <<< AgentProxyHub Managed Block <<<";

    private sealed record VsCodeCompatibleIdeSpec(
        string SeatId,
        string DisplayName,
        string RoamingFolderName,
        string WinExeName,
        string WinInstallSubdir,
        string MacAppName,
        string[] ProcessNames);

    private static readonly Dictionary<string, VsCodeCompatibleIdeSpec> VsCodeIdeSpecs = new(StringComparer.OrdinalIgnoreCase)
    {
        ["cursor"] = new("cursor", "Cursor", "Cursor", "Cursor.exe", "cursor", "Cursor", ["Cursor"]),
        ["windsurf"] = new("windsurf", "Windsurf", "Windsurf", "Windsurf.exe", "Windsurf", "Windsurf", ["Windsurf"]),
        ["kiro"] = new("kiro", "Kiro", "Kiro", "Kiro.exe", "Kiro", "Kiro", ["Kiro"]),
        ["vscode-copilot"] = new("vscode-copilot", "VS Code Copilot", "Code", "Code.exe", "Microsoft VS Code", "Visual Studio Code", ["Code"]),
        ["trae"] = new("trae", "Trae", "Trae", "Trae.exe", "Trae", "Trae", ["Trae"]),
        ["codebuddy"] = new("codebuddy", "CodeBuddy", "CodeBuddy", "CodeBuddy.exe", "CodeBuddy", "CodeBuddy", ["CodeBuddy", "codebuddy"])
    };

    private static readonly JsonDocumentOptions JsonDocOpts = new()
    {
        CommentHandling = JsonCommentHandling.Skip,
        AllowTrailingCommas = true
    };

    private static readonly JsonSerializerOptions WriteJsonOpts = new()
    {
        WriteIndented = true
    };

    private readonly string _userHome;
    private readonly string _appDataRoaming;
    private readonly string _appDataLocal;
    private readonly string _backupDir;
    private readonly string _launchersDir;
    private readonly Func<string[], bool> _processChecker;
    private readonly bool _isMacOs;
    private readonly object _opLock = new();
    private DateTime _inspectCacheExpiresUtc = DateTime.MinValue;
    private IReadOnlyList<SeatTakeoverStatus>? _inspectCache;

    private static readonly object ProcSnapshotLock = new();
    private static DateTime _procSnapshotExpiresUtc = DateTime.MinValue;
    private static HashSet<string> _procSnapshotNames = new(StringComparer.OrdinalIgnoreCase);

    public sealed class BackupEntry
    {
        public bool Existed { get; set; }
        public string? RawJson { get; set; }
    }

    private sealed class JsonTakeoverBackup
    {
        public string TargetPath { get; set; } = string.Empty;
        public bool FileExistedBefore { get; set; }
        public Dictionary<string, BackupEntry> Keys { get; set; } = new();
    }

    public AppProxyTakeoverService(
        string? customUserHome = null,
        string? customAppDataRoaming = null,
        string? customAppDataLocal = null,
        Func<string[], bool>? processChecker = null,
        bool? forceMacOs = null)
    {
        _userHome = string.IsNullOrWhiteSpace(customUserHome)
            ? Environment.GetFolderPath(Environment.SpecialFolder.UserProfile)
            : customUserHome;
        _isMacOs = forceMacOs ?? OperatingSystem.IsMacOS();
        _appDataRoaming = string.IsNullOrWhiteSpace(customAppDataRoaming)
            ? (_isMacOs
                ? Path.Combine(_userHome, "Library", "Application Support")
                : Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData))
            : customAppDataRoaming;
        _appDataLocal = string.IsNullOrWhiteSpace(customAppDataLocal)
            ? (_isMacOs
                ? Path.Combine(_userHome, "Library", "Application Support")
                : Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData))
            : customAppDataLocal;

        string hubDir = Path.Combine(_userHome, ".agent-proxy-hub");
        _backupDir = Path.Combine(hubDir, "takeover-backups");
        _launchersDir = Path.Combine(hubDir, "launchers");
        _processChecker = processChecker ?? DefaultCheckProcessRunning;
    }

    /// <summary>
    /// 使席位进程/接管检查短缓存失效（配置修改、接管切换后自动调用）
    /// </summary>
    public void InvalidateCache()
    {
        lock (_opLock)
        {
            _inspectCacheExpiresUtc = DateTime.MinValue;
            _inspectCache = null;
        }
        lock (ProcSnapshotLock)
        {
            _procSnapshotExpiresUtc = DateTime.MinValue;
        }
    }

    /// <summary>
    /// 只读检查全部席位的应用运行状态、配置文件接管状态与可用启动器路径（内置 2.5s 短缓存降低开销）
    /// </summary>
    public IReadOnlyList<SeatTakeoverStatus> InspectAll(IReadOnlyList<AppSeat> seats)
    {
        lock (_opLock)
        {
            DateTime now = DateTime.UtcNow;
            if (now <= _inspectCacheExpiresUtc && _inspectCache != null && _inspectCache.Count == seats.Count)
            {
                return _inspectCache;
            }
            var fresh = seats.Select(InspectSeatInternal).ToList();
            _inspectCache = fresh;
            _inspectCacheExpiresUtc = now.AddSeconds(2.5);
            return fresh;
        }
    }

    public SeatTakeoverStatus InspectSeat(AppSeat seat)
    {
        lock (_opLock)
        {
            return InspectSeatInternal(seat);
        }
    }

    /// <summary>
    /// 对指定席位启用或无损还原代理接管配置
    /// </summary>
    public (bool Ok, string Message, SeatTakeoverStatus Status) SetTakeover(AppSeat seat, bool enable)
    {
        lock (_opLock)
        {
            try
            {
                (bool ok, string msg) = seat.Id switch
                {
                    "claude" => enable ? EnableClaudeTakeover(seat) : RestoreClaudeTakeover(),
                    "agy" or "antigravity" => enable ? EnableAntigravityTakeover(seat) : RestoreAntigravityTakeover(),
                    "chatgpt" => enable ? EnableChatGptLauncherTakeover(seat) : RestoreChatGptLauncherTakeover(),
                    "zed" => enable ? EnableZedTakeover(seat) : RestoreZedTakeover(),
                    _ when VsCodeIdeSpecs.TryGetValue(seat.Id, out var ideSpec) =>
                        enable ? EnableVsCodeIdeTakeover(seat, ideSpec) : RestoreVsCodeIdeTakeover(ideSpec),
                    _ => enable ? EnableGenericLauncherTakeover(seat) : RestoreGenericLauncherTakeover(seat)
                };

                _inspectCacheExpiresUtc = DateTime.MinValue;
                _inspectCache = null;
                var status = InspectSeatInternal(seat);
                return (ok, msg, status);
            }
            catch (Exception ex)
            {
                var status = InspectSeatInternal(seat);
                return (false, $"接管操作失败（原配置未改动）：{ex.Message}", status);
            }
        }
    }

    /// <summary>
    /// 安全重启并携带独立代理端口重连（严格禁止终止正在运行的 Antigravity 与本网关进程）
    /// </summary>
    public async Task<(bool Ok, string Message)> GracefulRestartWithProxyAsync(AppSeat seat, CancellationToken ct = default)
    {
        if (seat.Id is "agy" or "antigravity")
        {
            return (false, "为保护当前正在运行的 Antigravity 会话，系统禁止一键强制结束或自动重启 Antigravity；请先确认已开启「一键接管」，再由您手动重开窗口。");
        }

        string[] procNames = ResolveProcessNames(seat);
        if (procNames.Length == 0 && VsCodeIdeSpecs.TryGetValue(seat.Id, out var spec))
            procNames = spec.ProcessNames;

        bool isMultiWindowIde = VsCodeIdeSpecs.ContainsKey(seat.Id) || seat.Id.Equals("zed", StringComparison.OrdinalIgnoreCase);
        bool isClaudeDesktop = seat.Id.Equals("claude-desktop", StringComparison.OrdinalIgnoreCase);
        bool isClaudeCli = seat.Id.Equals("claude", StringComparison.OrdinalIgnoreCase);
        int currentPid = Environment.ProcessId;
        int killed = 0;
        foreach (string procName in procNames)
        {
            if (procName.Contains("Antigravity", StringComparison.OrdinalIgnoreCase)
                || procName.Contains("language_server", StringComparison.OrdinalIgnoreCase)
                || procName.Contains("AgentProxyHub", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }

            try
            {
                foreach (var p in Process.GetProcessesByName(procName))
                {
                    using (p)
                    {
                        try
                        {
                            if (p.Id == currentPid || p.HasExited)
                                continue;

                            // 双向防误杀：claude-desktop 不误杀 CLI，claude CLI 也不误杀 Claude Desktop 桌面窗口
                            if (isClaudeDesktop)
                            {
                                string? procPath = null;
                                try { procPath = p.MainModule?.FileName; } catch { }
                                if (!string.IsNullOrWhiteSpace(procPath) &&
                                    (procPath.Contains("npm", StringComparison.OrdinalIgnoreCase)
                                     || procPath.Contains("nodejs", StringComparison.OrdinalIgnoreCase)
                                     || procPath.Contains(".claude", StringComparison.OrdinalIgnoreCase)
                                     || procPath.Contains("bun", StringComparison.OrdinalIgnoreCase)
                                     || procPath.Contains("pnpm", StringComparison.OrdinalIgnoreCase)))
                                {
                                    continue;
                                }
                                if (p.MainWindowHandle == IntPtr.Zero && string.IsNullOrWhiteSpace(procPath))
                                    continue;
                            }
                            else if (isClaudeCli)
                            {
                                string? procPath = null;
                                try { procPath = p.MainModule?.FileName; } catch { }
                                if (!string.IsNullOrWhiteSpace(procPath) &&
                                    (procPath.Contains("AnthropicClaude", StringComparison.OrdinalIgnoreCase)
                                     || procPath.Contains("WindowsApps", StringComparison.OrdinalIgnoreCase)
                                     || procPath.Contains("Claude.app", StringComparison.OrdinalIgnoreCase)))
                                {
                                    continue;
                                }
                                if (p.MainWindowHandle != IntPtr.Zero)
                                    continue;
                            }

                            p.CloseMainWindow();
                            if (isMultiWindowIde)
                            {
                                // 多工作区 IDE 仅请求礼貌关闭，严禁 Kill(entireProcessTree: true) 强杀未保存窗口
                                if (p.WaitForExit(2000)) killed++;
                            }
                            else
                            {
                                if (!p.WaitForExit(900))
                                    p.Kill(entireProcessTree: true);
                                killed++;
                            }
                        }
                        catch { }
                    }
                }
            }
            catch { }
        }

        if (killed > 0)
            await Task.Delay(350, ct);

        var (ok, msg) = LaunchWithProxy(seat);
        return ok
            ? (true, killed > 0 ? $"已关闭 {killed} 个旧进程并重连 :{seat.LocalPort}：{msg}" : msg)
            : (false, msg);
    }

    /// <summary>
    /// 以独立进程环境变量注入/独立 User-Data-Dir 方式受控启动目标 AI 应用（绝不杀掉或重启正在运行的 Antigravity 会话）
    /// </summary>
    public (bool Ok, string Message) LaunchWithProxy(
        AppSeat seat,
        string? profileDir = null,
        string? extraArgs = null,
        string? workingDirectory = null,
        bool injectWebRtcGuard = true,
        string? exitTimezone = null)
    {
        lock (_opLock)
        {
            string baseSeatId = seat.Id.Split(":inst:", StringSplitOptions.None)[0];
            var baseDummy = baseSeatId == seat.Id ? seat : new AppSeat
            {
                Id = baseSeatId,
                Name = seat.Name,
                LocalPort = seat.LocalPort,
                BoundNodeId = seat.BoundNodeId,
                CustomExecutablePath = seat.CustomExecutablePath,
                CustomNoProxy = seat.CustomNoProxy,
                LaunchCommandWin = seat.LaunchCommandWin,
                LaunchCommandMac = seat.LaunchCommandMac,
                ProcessWin = seat.ProcessWin,
                ProcessMac = seat.ProcessMac
            };
            var status = InspectSeatInternal(baseDummy);
            string proxyHttp = $"http://127.0.0.1:{seat.LocalPort}";
            string proxySocks = $"socks5h://127.0.0.1:{seat.LocalPort}";
            string noProxy = BuildEffectiveNoProxy(seat, _isMacOs);

            if (baseSeatId is "agy" or "antigravity")
            {
                if (string.IsNullOrWhiteSpace(profileDir) && status.IsProcessRunning)
                {
                    return (true,
                        $"检测到 Antigravity 正在运行，为保护当前会话未强制重启；请确认已开启「一键接管」，下次打开 Antigravity 即可通过 :{seat.LocalPort} 独立出口运行。");
                }

                if (_isMacOs)
                {
                    string macTarget = ResolveCustomOrDetectedExe(seat, () => "Antigravity") ?? "Antigravity";
                    var psi = new ProcessStartInfo("open")
                    {
                        UseShellExecute = false
                    };
                    psi.ArgumentList.Add("-n");
                    psi.ArgumentList.Add("-a");
                    psi.ArgumentList.Add(macTarget);
                    psi.ArgumentList.Add("--args");
                    psi.ArgumentList.Add($"--proxy-server={proxyHttp}");
                    psi.ArgumentList.Add($"--proxy-bypass-list={BuildChromiumBypassList(noProxy)}");
                    if (injectWebRtcGuard)
                        psi.ArgumentList.Add("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                    if (!string.IsNullOrWhiteSpace(profileDir))
                        psi.ArgumentList.Add($"--user-data-dir={profileDir}");
                    AppendSplitArgs(psi, extraArgs);
                    ApplyProxyEnv(psi, proxyHttp, proxySocks, noProxy, exitTimezone);
                    Process.Start(psi);
                    return (true, $"已携带 :{seat.LocalPort} 代理参数启动 Antigravity");
                }

                string zhScript = GetAntigravityZhLaunchScriptPath();
                if (string.IsNullOrWhiteSpace(profileDir) && string.IsNullOrWhiteSpace(seat.CustomExecutablePath) && File.Exists(zhScript))
                {
                    string psExe = ResolveWindowsPowerShellExe();
                    var psi = new ProcessStartInfo(psExe)
                    {
                        UseShellExecute = false,
                        CreateNoWindow = true
                    };
                    psi.ArgumentList.Add("-NoProfile");
                    psi.ArgumentList.Add("-WindowStyle");
                    psi.ArgumentList.Add("Hidden");
                    psi.ArgumentList.Add("-ExecutionPolicy");
                    psi.ArgumentList.Add("Bypass");
                    psi.ArgumentList.Add("-File");
                    psi.ArgumentList.Add(zhScript);
                    ApplyProxyEnv(psi, proxyHttp, proxySocks, noProxy);
                    Process.Start(psi);
                    return (true, $"已通过独立专线 (:{seat.LocalPort}) 拉起 Antigravity");
                }

                string? exe = ResolveCustomOrDetectedExe(seat, ResolveAntigravityExe);
                if (!string.IsNullOrEmpty(exe))
                {
                    var psi = new ProcessStartInfo(exe)
                    {
                        UseShellExecute = false,
                        WorkingDirectory = !string.IsNullOrWhiteSpace(workingDirectory) && Directory.Exists(workingDirectory) ? workingDirectory : ""
                    };
                    psi.ArgumentList.Add($"--proxy-server={proxyHttp}");
                    psi.ArgumentList.Add($"--proxy-bypass-list={BuildChromiumBypassList(noProxy)}");
                    if (injectWebRtcGuard)
                        psi.ArgumentList.Add("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                    if (!string.IsNullOrWhiteSpace(profileDir))
                        psi.ArgumentList.Add($"--user-data-dir={profileDir}");
                    AppendSplitArgs(psi, extraArgs);
                    ApplyProxyEnv(psi, proxyHttp, proxySocks, noProxy, exitTimezone);
                    Process.Start(psi);
                    return (true, $"已携带 :{seat.LocalPort} 代理参数启动 Antigravity" + (!string.IsNullOrWhiteSpace(profileDir) ? " (独立配置目录)" : ""));
                }

                return (false, "未找到本机 Antigravity 可执行文件，可使用专属启动脚本或在「应用接管 & CLI」指定自定义路径。");
            }

            if (VsCodeIdeSpecs.TryGetValue(baseSeatId, out var launchIdeSpec))
            {
                return LaunchVsCodeCompatibleIde(seat, launchIdeSpec, proxyHttp, proxySocks, noProxy, profileDir, extraArgs, workingDirectory, injectWebRtcGuard, exitTimezone);
            }

            if (baseSeatId == "zed")
            {
                string? zedExe = _isMacOs ? "Zed" : ResolveCustomOrDetectedExe(seat, ResolveZedExe);
                if (!string.IsNullOrEmpty(zedExe))
                {
                    var psi = _isMacOs ? new ProcessStartInfo("open") { UseShellExecute = false } : new ProcessStartInfo(zedExe) { UseShellExecute = false };
                    if (_isMacOs)
                    {
                        psi.ArgumentList.Add("-n");
                        psi.ArgumentList.Add("-a");
                        psi.ArgumentList.Add(zedExe);
                        psi.ArgumentList.Add("--args");
                    }
                    if (!string.IsNullOrWhiteSpace(profileDir))
                    {
                        psi.ArgumentList.Add("--user-data-dir");
                        psi.ArgumentList.Add(profileDir);
                    }
                    if (!string.IsNullOrWhiteSpace(workingDirectory) && Directory.Exists(workingDirectory))
                        psi.WorkingDirectory = workingDirectory;
                    AppendSplitArgs(psi, extraArgs);
                    ApplyProxyEnv(psi, proxyHttp, proxySocks, noProxy);
                    Process.Start(psi);
                    return (true, $"已携带 :{seat.LocalPort} 独立代理环境变量启动 Zed");
                }
                return (false, "未找到 Zed 可执行文件；可在「应用接管 & CLI」自定义路径或使用 settings.json 接管。");
            }

            if (baseSeatId == "claude-desktop")
            {
                if (_isMacOs)
                {
                    string macTarget = ResolveCustomOrDetectedExe(seat, () => "Claude") ?? "Claude";
                    var psi = new ProcessStartInfo("open") { UseShellExecute = false };
                    psi.ArgumentList.Add("-a");
                    psi.ArgumentList.Add(macTarget);
                    psi.ArgumentList.Add("--args");
                    psi.ArgumentList.Add($"--proxy-server={proxyHttp}");
                    psi.ArgumentList.Add($"--proxy-bypass-list={BuildChromiumBypassList(noProxy)}");
                    if (injectWebRtcGuard)
                        psi.ArgumentList.Add("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                    if (!string.IsNullOrWhiteSpace(profileDir))
                        psi.ArgumentList.Add($"--user-data-dir={profileDir}");
                    ApplyProxyEnv(psi, proxyHttp, proxySocks, noProxy, exitTimezone);
                    Process.Start(psi);
                    return (true, $"已携带 :{seat.LocalPort} 代理参数启动 Claude Desktop");
                }

                string? claudeExe = ResolveCustomOrDetectedExe(seat, ResolveClaudeDesktopExe);
                if (!string.IsNullOrEmpty(claudeExe))
                {
                    var psi = new ProcessStartInfo(claudeExe) { UseShellExecute = false };
                    psi.ArgumentList.Add($"--proxy-server={proxyHttp}");
                    psi.ArgumentList.Add($"--proxy-bypass-list={BuildChromiumBypassList(noProxy)}");
                    if (injectWebRtcGuard)
                        psi.ArgumentList.Add("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                    if (!string.IsNullOrWhiteSpace(profileDir))
                        psi.ArgumentList.Add($"--user-data-dir={profileDir}");
                    AppendSplitArgs(psi, extraArgs);
                    ApplyProxyEnv(psi, proxyHttp, proxySocks, noProxy, exitTimezone);
                    Process.Start(psi);
                    return (true, $"已携带 :{seat.LocalPort} 代理参数启动 Claude Desktop");
                }
            }

            if (baseSeatId == "chatgpt-desktop")
            {
                if (_isMacOs)
                {
                    string macTarget = ResolveCustomOrDetectedExe(seat, () => "ChatGPT") ?? "ChatGPT";
                    var psi = new ProcessStartInfo("open") { UseShellExecute = false };
                    psi.ArgumentList.Add("-a");
                    psi.ArgumentList.Add(macTarget);
                    psi.ArgumentList.Add("--args");
                    psi.ArgumentList.Add($"--proxy-server={proxyHttp}");
                    psi.ArgumentList.Add($"--proxy-bypass-list={BuildChromiumBypassList(noProxy)}");
                    if (injectWebRtcGuard)
                        psi.ArgumentList.Add("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                    if (!string.IsNullOrWhiteSpace(profileDir))
                        psi.ArgumentList.Add($"--user-data-dir={profileDir}");
                    AppendSplitArgs(psi, extraArgs);
                    ApplyProxyEnv(psi, proxyHttp, proxySocks, noProxy, exitTimezone);
                    Process.Start(psi);
                    return (true, $"已携带 :{seat.LocalPort} 独立代理参数启动 ChatGPT Desktop");
                }

                string? chatGptExe = ResolveCustomOrDetectedExe(seat, ResolveChatGptDesktopExe);
                if (!string.IsNullOrEmpty(chatGptExe))
                {
                    var psi = new ProcessStartInfo(chatGptExe) { UseShellExecute = false };
                    psi.ArgumentList.Add($"--proxy-server={proxyHttp}");
                    psi.ArgumentList.Add($"--proxy-bypass-list={BuildChromiumBypassList(noProxy)}");
                    if (injectWebRtcGuard)
                        psi.ArgumentList.Add("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                    if (!string.IsNullOrWhiteSpace(profileDir))
                        psi.ArgumentList.Add($"--user-data-dir={profileDir}");
                    AppendSplitArgs(psi, extraArgs);
                    ApplyProxyEnv(psi, proxyHttp, proxySocks, noProxy, exitTimezone);
                    try
                    {
                        Process.Start(psi);
                    }
                    catch (System.ComponentModel.Win32Exception)
                    {
                        // 部分受限系统的 MSIX AppExecutionAlias 仅允许 ShellExecute 激活，自动平滑回退
                        var shellPsi = new ProcessStartInfo(chatGptExe) { UseShellExecute = true };
                        foreach (string arg in psi.ArgumentList)
                            shellPsi.ArgumentList.Add(arg);
                        Process.Start(shellPsi);
                    }
                    return (true, $"已携带 :{seat.LocalPort} 独立代理参数启动 ChatGPT Desktop ({Path.GetFileName(chatGptExe)})");
                }

                return (false, "未检测到 ChatGPT 桌面版（chatgpt-desktop.exe / ChatGPT.exe）；请先从 Microsoft Store 安装 ChatGPT / Codex 桌面端，或在「应用接管 & CLI」中指定自定义启动路径。");
            }

            // Claude Code / Codex / Gemini CLI / Grok Build / OpenCode 等：打开已预注入该席位代理环境变量（含可选隔离目录）的独立终端窗口
            string bannerTitle = seat.Name;
            string cliHint = !string.IsNullOrWhiteSpace(seat.CustomExecutablePath)
                ? seat.CustomExecutablePath.Trim()
                : ResolveCliHint(baseDummy);

            if (_isMacOs)
            {
                string scriptPath = WriteMacLauncherScript(seat, bannerTitle, cliHint, profileDir);
                var psi = new ProcessStartInfo("open") { UseShellExecute = false };
                psi.ArgumentList.Add("-a");
                psi.ArgumentList.Add("Terminal");
                psi.ArgumentList.Add(scriptPath);
                Process.Start(psi);
                return (true, $"已打开预注入 :{seat.LocalPort} 独立专线的 Terminal 终端");
            }

            string safeProfileDir = EscapePwshSingleQuoted(profileDir ?? string.Empty);
            string profileEnvCmd = string.IsNullOrWhiteSpace(profileDir)
                ? string.Empty
                : $"$env:CLAUDE_CONFIG_DIR='{safeProfileDir}'\n$env:CODEX_HOME='{safeProfileDir}'\n$env:GEMINI_CLI_HOME='{safeProfileDir}'\n$env:XDG_CONFIG_HOME='{safeProfileDir}'\n";
            string cdCmd = !string.IsNullOrWhiteSpace(workingDirectory) && Directory.Exists(workingDirectory)
                ? $"Set-Location -LiteralPath '{EscapePwshSingleQuoted(workingDirectory)}'\n"
                : string.Empty;

            // 使用多行脚本并通过 UTF-16LE Base64 (-EncodedCommand) 传递给 PowerShell，
            // 彻底规避 Windows Terminal (wt.exe) 把分号 ';' 误拆为多个标签页导致 0x80070002 报错的问题
            string initCmd =
                $"$Host.UI.RawUI.WindowTitle = 'Agent Proxy Hub · {EscapePwshSingleQuoted(bannerTitle)} (:{seat.LocalPort})'\n" +
                cdCmd +
                $"$env:HTTP_PROXY='{EscapePwshSingleQuoted(proxyHttp)}'\n" +
                $"$env:HTTPS_PROXY='{EscapePwshSingleQuoted(proxyHttp)}'\n" +
                $"$env:ALL_PROXY='{EscapePwshSingleQuoted(proxySocks)}'\n" +
                $"$env:NO_PROXY='{EscapePwshSingleQuoted(noProxy)}'\n" +
                profileEnvCmd +
                $"Write-Host '[Agent Proxy Hub] {EscapePwshSingleQuoted(bannerTitle)} 独立专线已挂载 -> {EscapePwshSingleQuoted(proxyHttp)}' -ForegroundColor Cyan\n" +
                $"Write-Host '直接输入 {EscapePwshSingleQuoted(cliHint)} 即可从专属出口通道通信，不影响系统或 Clash。' -ForegroundColor DarkGray";

            StartWindowsInteractiveShell(initCmd);
            return (true, $"已打开已注入 :{seat.LocalPort} 独立专线的交互式终端" + (!string.IsNullOrWhiteSpace(profileDir) ? $"（目录隔离: {profileDir}）" : ""));
        }
    }

    private SeatTakeoverStatus InspectSeatInternal(AppSeat seat)
    {
        string expectedProxy = $"http://127.0.0.1:{seat.LocalPort}";

        return seat.Id switch
        {
            "claude" => InspectClaude(seat, expectedProxy),
            "agy" or "antigravity" => InspectAntigravity(seat, expectedProxy),
            "chatgpt" => InspectChatGpt(seat, expectedProxy),
            "zed" => InspectZed(seat, expectedProxy),
            _ when VsCodeIdeSpecs.TryGetValue(seat.Id, out var spec) => InspectVsCodeIde(seat, expectedProxy, spec),
            _ => InspectGenericLauncher(seat, expectedProxy)
        };
    }

    private SeatTakeoverStatus InspectGenericLauncher(AppSeat seat, string expectedProxy)
    {
        string launcherPath = GetGenericLauncherPath(seat.Id);
        string[] procNames = ResolveProcessNames(seat);
        bool running = procNames.Length > 0 && _processChecker(procNames);
        bool takenOver = File.Exists(launcherPath) && File.ReadAllText(launcherPath).Contains(expectedProxy, StringComparison.OrdinalIgnoreCase);

        string? detectedDesktopExe = seat.Id switch
        {
            "claude-desktop" => ResolveClaudeDesktopExe(),
            "chatgpt-desktop" => ResolveChatGptDesktopExe(),
            _ => null
        };
        bool isDesktopAppSeat = seat.Id is "claude-desktop" or "chatgpt-desktop";

        return new SeatTakeoverStatus
        {
            SeatId = seat.Id,
            IsProcessRunning = running,
            SupportsConfigTakeover = true,
            IsTakenOver = takenOver,
            ModeSummary = seat.Id switch
            {
                "claude-desktop" => "Claude Desktop 桌面代理路由启动器",
                "chatgpt-desktop" => "ChatGPT Desktop 桌面代理路由启动器 (MSIX / Chromium)",
                _ => $"{seat.Name} 独立代理环境启动器"
            },
            TargetPath = launcherPath,
            LaunchExecutable = seat.Id switch
            {
                "claude-desktop" => detectedDesktopExe ?? "Claude",
                "chatgpt-desktop" => detectedDesktopExe ?? (_isMacOs ? "ChatGPT" : "chatgpt-desktop.exe"),
                _ => ResolveCliHint(seat)
            },
            StatusHint = takenOver
                ? $"已生成专属隔离启动脚本 ({expectedProxy})；点击「专线启动」即可以独立出口运行 {seat.Name}。"
                : (isDesktopAppSeat
                    ? (string.IsNullOrEmpty(detectedDesktopExe) && !_isMacOs
                        ? $"尚未探测到 {seat.Name} 可执行文件；可点击「一键接管」生成启动脚本或在右侧指定自定义启动路径。"
                        : $"已探测到 {seat.Name} ({Path.GetFileName(detectedDesktopExe ?? seat.Name)})：点击「一键接管」生成专属启动脚本，或直接点击「专线启动」携带 {expectedProxy} 拉起桌面端。")
                    : $"未生成启动封装：点击「一键接管」生成专属隔离启动脚本，或直接点击「专线启动」拉起预注入代理环境的终端。")
        };
    }

    private (bool Ok, string Message) EnableGenericLauncherTakeover(AppSeat seat)
    {
        Directory.CreateDirectory(_launchersDir);
        string path = GetGenericLauncherPath(seat.Id);
        string http = $"http://127.0.0.1:{seat.LocalPort}";
        string socks = $"socks5h://127.0.0.1:{seat.LocalPort}";
        string noProxy = BuildEffectiveNoProxy(seat, _isMacOs);
        string bypassList = BuildChromiumBypassList(noProxy);
        string cli = ResolveCliHint(seat);

        if (_isMacOs)
        {
            string body = seat.Id switch
            {
                "claude-desktop" => $"#!/usr/bin/env bash\nexport HTTPS_PROXY=\"{EscapeBashDoubleQuoted(http)}\"\nexport HTTP_PROXY=\"{EscapeBashDoubleQuoted(http)}\"\nexport ALL_PROXY=\"{EscapeBashDoubleQuoted(socks)}\"\nexport NO_PROXY=\"{EscapeBashDoubleQuoted(noProxy)}\"\nopen -a Claude --args --proxy-server=\"{EscapeBashDoubleQuoted(http)}\" --proxy-bypass-list=\"{EscapeBashDoubleQuoted(bypassList)}\" --force-webrtc-ip-handling-policy=disable_non_proxied_udp\n",
                "chatgpt-desktop" => $"#!/usr/bin/env bash\nexport HTTPS_PROXY=\"{EscapeBashDoubleQuoted(http)}\"\nexport HTTP_PROXY=\"{EscapeBashDoubleQuoted(http)}\"\nexport ALL_PROXY=\"{EscapeBashDoubleQuoted(socks)}\"\nexport NO_PROXY=\"{EscapeBashDoubleQuoted(noProxy)}\"\nopen -a ChatGPT --args --proxy-server=\"{EscapeBashDoubleQuoted(http)}\" --proxy-bypass-list=\"{EscapeBashDoubleQuoted(bypassList)}\" --force-webrtc-ip-handling-policy=disable_non_proxied_udp\n",
                _ => $"#!/usr/bin/env bash\nexport HTTPS_PROXY=\"{EscapeBashDoubleQuoted(http)}\"\nexport HTTP_PROXY=\"{EscapeBashDoubleQuoted(http)}\"\nexport ALL_PROXY=\"{EscapeBashDoubleQuoted(socks)}\"\nexport NO_PROXY=\"{EscapeBashDoubleQuoted(noProxy)}\"\necho \"[Agent Proxy Hub] {EscapeBashDoubleQuoted(seat.Name)} 独立出口已就绪 ({EscapeBashDoubleQuoted(http)})\"\nexec \"{EscapeBashDoubleQuoted(cli)}\" \"$@\"\n"
            };
            File.WriteAllText(path, body, new UTF8Encoding(false));
            EnsureUnixExecutable(path);
        }
        else
        {
            string resolvedChatGptExe = ResolveCustomOrDetectedExe(seat, ResolveChatGptDesktopExe)
                ?? Path.Combine(_appDataLocal, "Microsoft", "WindowsApps", "chatgpt-desktop.exe");
            string body = seat.Id switch
            {
                "claude-desktop" => $"$env:HTTPS_PROXY='{EscapePwshSingleQuoted(http)}'\r\n$env:HTTP_PROXY='{EscapePwshSingleQuoted(http)}'\r\n$env:ALL_PROXY='{EscapePwshSingleQuoted(socks)}'\r\n$env:NO_PROXY='{EscapePwshSingleQuoted(noProxy)}'\r\n$exe = \"$env:LOCALAPPDATA\\AnthropicClaude\\Claude.exe\"\r\nif (Test-Path $exe) {{ Start-Process -FilePath $exe -ArgumentList '--proxy-server={EscapePwshSingleQuoted(http)}','--proxy-bypass-list={EscapePwshSingleQuoted(bypassList)}','--force-webrtc-ip-handling-policy=disable_non_proxied_udp' }} else {{ Write-Host '未在默认目录找到 Claude.exe，请手动启动并附带 --proxy-server={EscapePwshSingleQuoted(http)}' }}\r\n",
                "chatgpt-desktop" => $"$env:HTTPS_PROXY='{EscapePwshSingleQuoted(http)}'\r\n$env:HTTP_PROXY='{EscapePwshSingleQuoted(http)}'\r\n$env:ALL_PROXY='{EscapePwshSingleQuoted(socks)}'\r\n$env:NO_PROXY='{EscapePwshSingleQuoted(noProxy)}'\r\n$exe = '{EscapePwshSingleQuoted(resolvedChatGptExe)}'\r\nif (Test-Path $exe) {{ Start-Process -FilePath $exe -ArgumentList '--proxy-server={EscapePwshSingleQuoted(http)}','--proxy-bypass-list={EscapePwshSingleQuoted(bypassList)}','--force-webrtc-ip-handling-policy=disable_non_proxied_udp' }} else {{ Write-Host '未找到 ChatGPT Desktop，请先安装或手动启动并附带 --proxy-server={EscapePwshSingleQuoted(http)}' }}\r\n",
                _ => $"$env:HTTPS_PROXY='{EscapePwshSingleQuoted(http)}'\r\n$env:HTTP_PROXY='{EscapePwshSingleQuoted(http)}'\r\n$env:ALL_PROXY='{EscapePwshSingleQuoted(socks)}'\r\n$env:NO_PROXY='{EscapePwshSingleQuoted(noProxy)}'\r\nWrite-Host '[Agent Proxy Hub] {EscapePwshSingleQuoted(seat.Name)} 独立出口已就绪 ({EscapePwshSingleQuoted(http)})' -ForegroundColor Cyan\r\nWrite-Host '直接运行: {EscapePwshSingleQuoted(cli)}' -ForegroundColor Green\r\n"
            };
            File.WriteAllText(path, body, new UTF8Encoding(true));
        }

        return (true, $"已为 {seat.Name} 生成独立隔离启动器 ({http})");
    }

    private (bool Ok, string Message) RestoreGenericLauncherTakeover(AppSeat seat)
    {
        string path = GetGenericLauncherPath(seat.Id);
        if (File.Exists(path)) File.Delete(path);
        return (true, $"已移除 {seat.Name} 托管启动脚本");
    }

    private string GetGenericLauncherPath(string seatId)
    {
        string safe = Regex.Replace(seatId, @"[^a-zA-Z0-9_-]", "_");
        return Path.Combine(_launchersDir, _isMacOs ? $"launch-{safe}.sh" : $"launch-{safe}.ps1");
    }

    private string? ResolveClaudeDesktopExe()
    {
        string[] candidates =
        [
            Path.Combine(_appDataLocal, "AnthropicClaude", "Claude.exe"),
            Path.Combine(_appDataLocal, "Programs", "claude-desktop", "Claude.exe"),
            Path.Combine(_appDataLocal, "Programs", "Claude", "Claude.exe")
        ];
        return candidates.FirstOrDefault(File.Exists);
    }

    private string? ResolveChatGptDesktopExe() =>
        ResolveChatGptDesktopExecutable(_appDataLocal, Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles));

    /// <summary>
    /// 按优先级探测 Windows ChatGPT / Codex 桌面端可执行路径：
    /// 优先使用官方 MSIX AppExecutionAlias (chatgpt-desktop.exe) 以完整保留商店包身份与沙箱服务上下文
    /// </summary>
    public static string? ResolveChatGptDesktopExecutable(string appDataLocal, string programFiles)
    {
        string[] directCandidates =
        [
            Path.Combine(appDataLocal, "Microsoft", "WindowsApps", "chatgpt-desktop.exe"),
            Path.Combine(appDataLocal, "Microsoft", "WindowsApps", "chatgpt.exe"),
            Path.Combine(appDataLocal, "Programs", "ChatGPT", "ChatGPT.exe"),
            Path.Combine(appDataLocal, "OpenAI", "ChatGPT", "ChatGPT.exe"),
            Path.Combine(programFiles, "ChatGPT", "ChatGPT.exe")
        ];
        foreach (string p in directCandidates)
        {
            if (File.Exists(p)) return p;
        }

        // 回退扫描 MSIX 安装目录（若用户在系统设置中关闭了 AppExecutionAlias）
        try
        {
            string winApps = Path.Combine(programFiles, "WindowsApps");
            if (Directory.Exists(winApps))
            {
                foreach (string pattern in new[] { "OpenAI.ChatGPT-Desktop_*", "OpenAI.Codex_*" })
                {
                    foreach (string dir in Directory.GetDirectories(winApps, pattern).OrderByDescending(d => d, StringComparer.OrdinalIgnoreCase))
                    {
                        string appExe = Path.Combine(dir, "app", "ChatGPT.exe");
                        if (File.Exists(appExe)) return appExe;
                        string rootExe = Path.Combine(dir, "ChatGPT.exe");
                        if (File.Exists(rootExe)) return rootExe;
                    }
                }
            }
        }
        catch
        {
            // WindowsApps 目录受系统 ACL 保护时静默忽略
        }

        return null;
    }

    private static string ResolveCliHint(AppSeat seat) => seat.Id switch
    {
        "claude" => "claude",
        "chatgpt" => "codex",
        "claude-desktop" => "Claude",
        "chatgpt-desktop" => "chatgpt-desktop.exe",
        "gemini-cli" => "gemini",
        "grok-build" => "grok",
        "opencode" => "opencode",
        "openclaw" => "openclaw",
        "hermes" => "hermes",
        "pi" => "pi",
        "minimax-code" => "minimax",
        "kimi-code" => "kimi",
        "deepseek-harness" => "deepseek",
        "oh-my-pi" => "omp",
        "windsurf" => "windsurf",
        "kiro" => "kiro",
        "vscode-copilot" => "code",
        "zed" => "zed",
        "trae" => "trae",
        "codebuddy" => "codebuddy",
        _ => string.IsNullOrWhiteSpace(seat.LaunchCommandWin) ? seat.Id : seat.LaunchCommandWin.Split(' ')[0]
    };

    private static string[] ResolveProcessNames(AppSeat seat) => seat.Id switch
    {
        "claude" => ["claude"],
        "claude-desktop" => ["Claude"],
        "chatgpt-desktop" => ["ChatGPT"],
        "cursor" => ["Cursor"],
        "chatgpt" => ["codex"],
        "gemini-cli" => ["gemini"],
        "grok-build" => ["grok"],
        "opencode" => ["opencode"],
        "openclaw" => ["openclaw"],
        "hermes" => ["hermes"],
        "pi" => ["pi"],
        "minimax-code" => ["minimax"],
        "kimi-code" => ["kimi"],
        "deepseek-harness" => ["deepseek"],
        "oh-my-pi" => ["omp"],
        "windsurf" => ["Windsurf"],
        "kiro" => ["Kiro"],
        "vscode-copilot" => ["Code"],
        "zed" => ["Zed", "zed"],
        "trae" => ["Trae"],
        "codebuddy" => ["CodeBuddy", "codebuddy"],
        _ => []
    };

    private SeatTakeoverStatus InspectClaude(AppSeat seat, string expectedProxy)
    {
        string path = GetClaudeSettingsPath();
        bool running = _processChecker(["claude"]);
        bool takenOver = false;

        if (File.Exists(path))
        {
            try
            {
                var root = JsonNode.Parse(File.ReadAllText(path), null, JsonDocOpts) as JsonObject;
                string? current = root?["env"]?["HTTPS_PROXY"]?.GetValue<string>();
                takenOver = string.Equals(current, expectedProxy, StringComparison.OrdinalIgnoreCase);
            }
            catch { }
        }

        return new SeatTakeoverStatus
        {
            SeatId = seat.Id,
            IsProcessRunning = running,
            SupportsConfigTakeover = true,
            IsTakenOver = takenOver,
            ModeSummary = "Claude Code 配置直写 (~/.claude/settings.json)",
            TargetPath = path,
            LaunchExecutable = "claude",
            StatusHint = takenOver
                ? $"已将 HTTPS_PROXY / HTTP_PROXY 写入 Claude Code 配置 ({expectedProxy})，保留全部已有凭据。"
                : (running
                    ? $"检测到 claude 正在运行但未接入 :{seat.LocalPort}，点击「一键接管」写入配置后新建对话/重启 CLI 生效。"
                    : $"未接管配置：点击「一键接管」可将 {expectedProxy} 无损写入 ~/.claude/settings.json。")
        };
    }

    private SeatTakeoverStatus InspectVsCodeIde(AppSeat seat, string expectedProxy, VsCodeCompatibleIdeSpec spec)
    {
        string path = GetVsCodeIdeSettingsPath(spec);
        bool running = _processChecker(spec.ProcessNames);
        bool takenOver = false;

        if (File.Exists(path))
        {
            try
            {
                var root = JsonNode.Parse(File.ReadAllText(path), null, JsonDocOpts) as JsonObject;
                string? current = root?["http.proxy"]?.GetValue<string>();
                takenOver = string.Equals(current, expectedProxy, StringComparison.OrdinalIgnoreCase);
            }
            catch { }
        }

        string? exe = _isMacOs ? $"/Applications/{spec.MacAppName}.app" : ResolveVsCodeIdeExe(spec);

        return new SeatTakeoverStatus
        {
            SeatId = seat.Id,
            IsProcessRunning = running,
            SupportsConfigTakeover = true,
            IsTakenOver = takenOver,
            ModeSummary = $"{spec.DisplayName} User/settings.json 热接管",
            TargetPath = path,
            LaunchExecutable = exe,
            StatusHint = takenOver
                ? $"已接入 {spec.DisplayName} 配置 (http.proxy = {expectedProxy})，修改配置即刻热生效。"
                : (running
                    ? $"检测到 {spec.DisplayName} 正在运行但未指向 :{seat.LocalPort}，点击「一键接管」立即写入 http.proxy 热生效。"
                    : $"未接管配置：点击「一键接管」即可把 {spec.DisplayName} 流量定向到 :{seat.LocalPort}。")
        };
    }

    private SeatTakeoverStatus InspectZed(AppSeat seat, string expectedProxy)
    {
        string path = GetZedSettingsPath();
        bool running = _processChecker(["Zed", "zed"]);
        bool takenOver = false;

        if (File.Exists(path))
        {
            try
            {
                var root = JsonNode.Parse(File.ReadAllText(path), null, JsonDocOpts) as JsonObject;
                string? current = root?["proxy"]?.GetValue<string>();
                takenOver = string.Equals(current, expectedProxy, StringComparison.OrdinalIgnoreCase);
            }
            catch { }
        }

        string? exe = _isMacOs ? "/Applications/Zed.app" : ResolveZedExe();
        return new SeatTakeoverStatus
        {
            SeatId = seat.Id,
            IsProcessRunning = running,
            SupportsConfigTakeover = true,
            IsTakenOver = takenOver,
            ModeSummary = "Zed settings.json 原生代理字段热接管",
            TargetPath = path,
            LaunchExecutable = exe,
            StatusHint = takenOver
                ? $"已将 proxy = {expectedProxy} 无损写入 Zed settings.json。"
                : $"未接管：点击「一键接管」把 Zed 独立配置定向到 :{seat.LocalPort}。"
        };
    }

    private SeatTakeoverStatus InspectAntigravity(AppSeat seat, string expectedProxy)
    {
        string zhScript = GetAntigravityZhLaunchScriptPath();
        bool hasZhLauncher = !_isMacOs && File.Exists(zhScript);
        string agySettingsPath = GetAntigravityIdeSettingsPath();
        string launcherCmd = GetAntigravityProxyLauncherPath();
        bool running = _processChecker(["Antigravity", "language_server"]);

        bool zhMatched = false;
        if (hasZhLauncher)
        {
            try
            {
                string content = File.ReadAllText(zhScript);
                zhMatched = content.Contains(ManagedBlockStart, StringComparison.Ordinal)
                    && content.Contains(expectedProxy, StringComparison.OrdinalIgnoreCase);
            }
            catch { }
        }

        bool cmdMatched = false;
        if (File.Exists(launcherCmd))
        {
            try
            {
                string content = File.ReadAllText(launcherCmd);
                cmdMatched = content.Contains(expectedProxy, StringComparison.OrdinalIgnoreCase);
            }
            catch { }
        }

        bool takenOver = hasZhLauncher ? zhMatched : cmdMatched;
        string? exe = _isMacOs ? "/Applications/Antigravity.app" : ResolveAntigravityExe();

        string hint;
        if (takenOver && running)
        {
            hint = $"启动器已接管 ({expectedProxy})；当前运行中的 Antigravity 若是在接管前启动的，重启一次应用后流量即切入 :{seat.LocalPort}。";
        }
        else if (takenOver)
        {
            hint = $"启动器已接管（含 150ms 端口探活守卫）：直接从桌面快捷方式打开 Antigravity 即走 :{seat.LocalPort}。";
        }
        else if (running)
        {
            hint = $"当前运行中的 Antigravity 启动时未传入 :{seat.LocalPort}（因此吞吐显示 0 B）；点击「一键接管」后下次打开即自动接入。";
        }
        else
        {
            hint = $"未接管：点击「一键接管」将注入带端口探活守卫的启动配置并生成专属快捷脚本 ({expectedProxy})。";
        }

        return new SeatTakeoverStatus
        {
            SeatId = seat.Id,
            IsProcessRunning = running,
            SupportsConfigTakeover = true,
            IsTakenOver = takenOver,
            ModeSummary = hasZhLauncher
                ? "Antigravity 自愈启动器守护接管 (带探活守卫)"
                : "Antigravity 专属代理启动器 + CLI 环境",
            TargetPath = hasZhLauncher ? zhScript : (File.Exists(agySettingsPath) ? agySettingsPath : launcherCmd),
            LaunchExecutable = exe ?? launcherCmd,
            StatusHint = hint
        };
    }

    private SeatTakeoverStatus InspectChatGpt(AppSeat seat, string expectedProxy)
    {
        string launcherPath = GetCodexLauncherPath();
        bool running = _processChecker(["codex"]);
        bool takenOver = false;

        if (File.Exists(launcherPath))
        {
            try
            {
                takenOver = File.ReadAllText(launcherPath).Contains(expectedProxy, StringComparison.OrdinalIgnoreCase);
            }
            catch { }
        }

        return new SeatTakeoverStatus
        {
            SeatId = seat.Id,
            IsProcessRunning = running,
            SupportsConfigTakeover = true,
            IsTakenOver = takenOver,
            ModeSummary = "Codex / ChatGPT 独立专线启动器",
            TargetPath = launcherPath,
            LaunchExecutable = launcherPath,
            StatusHint = takenOver
                ? $"已生成 Codex 独立代理启动脚本 ({expectedProxy})，也可直接点击「专线启动」打开终端。"
                : $"未生成启动封装：点击「一键接管」生成专属启动脚本，或点击「专线启动」拉起已注入环境的终端。"
        };
    }

    private (bool Ok, string Message) EnableClaudeTakeover(AppSeat seat)
    {
        string path = GetClaudeSettingsPath();
        string proxy = $"http://127.0.0.1:{seat.LocalPort}";
        var updates = new Dictionary<string, JsonNode?>
        {
            ["HTTP_PROXY"] = JsonValue.Create(proxy),
            ["HTTPS_PROXY"] = JsonValue.Create(proxy),
            ["NO_PROXY"] = JsonValue.Create(BuildEffectiveNoProxy(seat, _isMacOs))
        };

        UpdateJsonObjectWithBackup("claude", path, ["env"], updates);
        return (true, $"已无损接管 Claude Code 配置（HTTPS_PROXY -> {proxy}）");
    }

    private (bool Ok, string Message) RestoreClaudeTakeover()
    {
        bool restored = RestoreJsonObjectFromBackup("claude", ["env"]);
        return restored
            ? (true, "已按备份无损还原 ~/.claude/settings.json 原始代理设置")
            : (true, "未检测到历史接管备份，~/.claude/settings.json 保持原样");
    }

    private (bool Ok, string Message) EnableVsCodeIdeTakeover(AppSeat seat, VsCodeCompatibleIdeSpec spec)
    {
        string path = GetVsCodeIdeSettingsPath(spec);
        string proxy = $"http://127.0.0.1:{seat.LocalPort}";
        var updates = new Dictionary<string, JsonNode?>
        {
            ["http.proxy"] = JsonValue.Create(proxy),
            ["http.proxySupport"] = JsonValue.Create("override")
        };

        UpdateJsonObjectWithBackup(spec.SeatId, path, [], updates);
        return (true, $"已无损写入 {spec.DisplayName} settings.json（http.proxy -> {proxy}）");
    }

    private (bool Ok, string Message) RestoreVsCodeIdeTakeover(VsCodeCompatibleIdeSpec spec)
    {
        bool restored = RestoreJsonObjectFromBackup(spec.SeatId, []);
        return restored
            ? (true, $"已按备份无损还原 {spec.DisplayName} 原始代理设置")
            : (true, $"未检测到 {spec.DisplayName} 历史接管备份，原配置未改动");
    }

    private (bool Ok, string Message) EnableZedTakeover(AppSeat seat)
    {
        string path = GetZedSettingsPath();
        string proxy = $"http://127.0.0.1:{seat.LocalPort}";
        UpdateJsonObjectWithBackup("zed", path, [], new Dictionary<string, JsonNode?>
        {
            ["proxy"] = JsonValue.Create(proxy)
        });
        return (true, $"已无损写入 Zed settings.json（proxy -> {proxy}）");
    }

    private (bool Ok, string Message) RestoreZedTakeover()
    {
        bool restored = RestoreJsonObjectFromBackup("zed", []);
        return restored
            ? (true, "已按备份无损还原 Zed 原始代理设置")
            : (true, "未检测到 Zed 历史接管备份，原配置未改动");
    }

    private (bool Ok, string Message) LaunchVsCodeCompatibleIde(
        AppSeat seat,
        VsCodeCompatibleIdeSpec spec,
        string proxyHttp,
        string proxySocks,
        string noProxy,
        string? profileDir,
        string? extraArgs,
        string? workingDirectory,
        bool injectWebRtcGuard = true,
        string? exitTimezone = null)
    {
        if (_isMacOs)
        {
            string macTarget = ResolveCustomOrDetectedExe(seat, () => spec.MacAppName) ?? spec.MacAppName;
            var psi = new ProcessStartInfo("open") { UseShellExecute = false };
            if (!string.IsNullOrWhiteSpace(profileDir)) psi.ArgumentList.Add("-n");
            psi.ArgumentList.Add("-a");
            psi.ArgumentList.Add(macTarget);
            psi.ArgumentList.Add("--args");
            psi.ArgumentList.Add($"--proxy-server={proxyHttp}");
            psi.ArgumentList.Add($"--proxy-bypass-list={BuildChromiumBypassList(noProxy)}");
            if (injectWebRtcGuard)
                psi.ArgumentList.Add("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
            if (!string.IsNullOrWhiteSpace(profileDir))
                psi.ArgumentList.Add($"--user-data-dir={profileDir}");
            AppendSplitArgs(psi, extraArgs);
            ApplyProxyEnv(psi, proxyHttp, proxySocks, noProxy, exitTimezone);
            Process.Start(psi);
            return (true, $"已携带 :{seat.LocalPort} 代理参数启动 {spec.DisplayName}");
        }

        string? exe = ResolveCustomOrDetectedExe(seat, () => ResolveVsCodeIdeExe(spec));
        if (!string.IsNullOrEmpty(exe))
        {
            var psi = new ProcessStartInfo(exe) { UseShellExecute = false };
            if (!string.IsNullOrWhiteSpace(workingDirectory) && Directory.Exists(workingDirectory))
                psi.WorkingDirectory = workingDirectory;
            psi.ArgumentList.Add($"--proxy-server={proxyHttp}");
            psi.ArgumentList.Add($"--proxy-bypass-list={BuildChromiumBypassList(noProxy)}");
            if (injectWebRtcGuard)
                psi.ArgumentList.Add("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
            if (!string.IsNullOrWhiteSpace(profileDir))
                psi.ArgumentList.Add($"--user-data-dir={profileDir}");
            AppendSplitArgs(psi, extraArgs);
            ApplyProxyEnv(psi, proxyHttp, proxySocks, noProxy, exitTimezone);
            Process.Start(psi);
            return (true, $"已携带 :{seat.LocalPort} 代理参数启动 {spec.DisplayName}" + (!string.IsNullOrWhiteSpace(profileDir) ? " (独立配置目录)" : ""));
        }

        return (false, $"未在常见路径找到 {spec.WinExeName}；可在「应用接管 & CLI」指定自定义可执行路径，或使用 settings.json 热接管。");
    }

    private (bool Ok, string Message) EnableAntigravityTakeover(AppSeat seat)
    {
        string proxy = $"http://127.0.0.1:{seat.LocalPort}";
        string socksProxy = $"socks5h://127.0.0.1:{seat.LocalPort}";
        string noProxy = BuildEffectiveNoProxy(seat, _isMacOs);

        // 1. 生成独立代理启动脚本（Windows .cmd 或 macOS .command）
        Directory.CreateDirectory(_launchersDir);
        string launcherPath = GetAntigravityProxyLauncherPath();
        if (_isMacOs)
        {
            string script =
                "#!/bin/bash\n" +
                $"export HTTP_PROXY=\"{proxy}\"\n" +
                $"export HTTPS_PROXY=\"{proxy}\"\n" +
                $"export ALL_PROXY=\"{socksProxy}\"\n" +
                $"export NO_PROXY=\"{noProxy}\"\n" +
                $"open -a Antigravity --args --proxy-server=\"{proxy}\" --proxy-bypass-list=\"<-loopback>;localhost;127.0.0.1;[::1]\"\n";
            File.WriteAllText(launcherPath, script, new UTF8Encoding(false));
            EnsureUnixExecutable(launcherPath);
        }
        else
        {
            string exe = ResolveAntigravityExe() ?? @"%LOCALAPPDATA%\Programs\antigravity\Antigravity.exe";
            string script =
                "@echo off\r\n" +
                $"set HTTP_PROXY={proxy}\r\n" +
                $"set HTTPS_PROXY={proxy}\r\n" +
                $"set ALL_PROXY={socksProxy}\r\n" +
                $"set NO_PROXY={noProxy}\r\n" +
                $"start \"\" \"{exe}\" --proxy-server=\"{proxy}\" --proxy-bypass-list=\"<-loopback>;localhost;127.0.0.1;[::1]\"\r\n";
            File.WriteAllText(launcherPath, script, new UTF8Encoding(false));
            EnsureUnixExecutable(launcherPath);
        }

        // 2. 若本机存在 Antigravity-Zh-Auto 启动器，幂等注入带 150ms 探活守卫的托管块
        string zhScript = GetAntigravityZhLaunchScriptPath();
        bool injectedZh = false;
        if (!_isMacOs && File.Exists(zhScript))
        {
            Directory.CreateDirectory(_backupDir);
            string bakPath = Path.Combine(_backupDir, "agy-run-launch.ps1.bak");
            string raw = File.ReadAllText(zhScript);
            if (!File.Exists(bakPath))
            {
                File.WriteAllText(bakPath, StripManagedBlock(raw), new UTF8Encoding(true));
            }

            string block = BuildPowerShellProbeBlock(seat.LocalPort, proxy, socksProxy, noProxy);
            string updated = UpsertManagedBlockInPowerShell(raw, block);
            File.WriteAllText(zhScript, updated, new UTF8Encoding(true));
            injectedZh = true;
        }

        // 3. 若用户本来已有 VS Code 兼容的用户 settings.json（或 Antigravity CLI settings.json），一并做带备份无损同步
        string ideSettings = GetAntigravityIdeSettingsPath();
        if (File.Exists(ideSettings))
        {
            UpdateJsonObjectWithBackup("agy-ide", ideSettings, [], new Dictionary<string, JsonNode?>
            {
                ["http.proxy"] = JsonValue.Create(proxy),
                ["http.proxySupport"] = JsonValue.Create("override")
            });
        }

        return (true, injectedZh
            ? $"已接管 Antigravity 启动器（:{seat.LocalPort}，含未启动网关自动直连守卫）；下次打开 Antigravity 即生效。"
            : $"已生成 Antigravity 专属代理启动器 ({launcherPath})，后续通过该启动器或本控制台启动即走 :{seat.LocalPort}。");
    }

    private (bool Ok, string Message) RestoreAntigravityTakeover()
    {
        string zhScript = GetAntigravityZhLaunchScriptPath();
        if (!_isMacOs && File.Exists(zhScript))
        {
            string raw = File.ReadAllText(zhScript);
            if (raw.Contains(ManagedBlockStart, StringComparison.Ordinal))
            {
                string cleaned = StripManagedBlock(raw);
                File.WriteAllText(zhScript, cleaned, new UTF8Encoding(true));
            }
            string bakPath = Path.Combine(_backupDir, "agy-run-launch.ps1.bak");
            if (File.Exists(bakPath)) File.Delete(bakPath);
        }

        string launcherPath = GetAntigravityProxyLauncherPath();
        if (File.Exists(launcherPath)) File.Delete(launcherPath);

        _ = RestoreJsonObjectFromBackup("agy-ide", []);
        return (true, "已安全移除 Antigravity 托管代理块并还原原始启动配置");
    }

    private (bool Ok, string Message) EnableChatGptLauncherTakeover(AppSeat seat)
    {
        Directory.CreateDirectory(_launchersDir);
        string proxy = $"http://127.0.0.1:{seat.LocalPort}";
        string socksProxy = $"socks5h://127.0.0.1:{seat.LocalPort}";
        string noProxy = BuildEffectiveNoProxy(seat, _isMacOs);
        string path = GetCodexLauncherPath();

        if (_isMacOs)
        {
            string content =
                "#!/bin/bash\n" +
                $"export HTTP_PROXY=\"{proxy}\"\n" +
                $"export HTTPS_PROXY=\"{proxy}\"\n" +
                $"export ALL_PROXY=\"{socksProxy}\"\n" +
                $"export NO_PROXY=\"{noProxy}\"\n" +
                "echo \"[Agent Proxy Hub] Codex 独立专线已挂载 -> $HTTPS_PROXY\"\n" +
                "exec $SHELL -l\n";
            File.WriteAllText(path, content, new UTF8Encoding(false));
            EnsureUnixExecutable(path);
        }
        else
        {
            string block = BuildPowerShellProbeBlock(seat.LocalPort, proxy, socksProxy, noProxy);
            string content =
                "# Agent Proxy Hub — Codex CLI / ChatGPT 独立代理终端启动脚本\r\n" +
                block + "\r\n" +
                $"Write-Host '[Agent Proxy Hub] Codex CLI 独立出口已准备 -> {proxy}' -ForegroundColor Cyan\r\n";
            File.WriteAllText(path, content, new UTF8Encoding(true));
        }

        return (true, $"已生成 Codex / ChatGPT 专属专线启动脚本（:{seat.LocalPort}）");
    }

    private (bool Ok, string Message) RestoreChatGptLauncherTakeover()
    {
        string path = GetCodexLauncherPath();
        if (File.Exists(path)) File.Delete(path);
        return (true, "已移除 Codex / ChatGPT 托管启动脚本");
    }

    private void UpdateJsonObjectWithBackup(
        string backupKey,
        string targetFilePath,
        string[] nestedObjectPath,
        Dictionary<string, JsonNode?> updates)
    {
        Directory.CreateDirectory(_backupDir);
        string? parentDir = Path.GetDirectoryName(targetFilePath);
        if (!string.IsNullOrEmpty(parentDir))
        {
            Directory.CreateDirectory(parentDir);
        }

        bool fileExisted = File.Exists(targetFilePath);
        string rawBefore = fileExisted ? File.ReadAllText(targetFilePath) : "{}\n";
        JsonObject rootObj;
        if (fileExisted)
        {
            var parsed = string.IsNullOrWhiteSpace(rawBefore)
                ? new JsonObject()
                : JsonNode.Parse(rawBefore, null, JsonDocOpts) as JsonObject;
            rootObj = parsed ?? throw new InvalidOperationException($"目标文件不是合法 JSON 对象: {targetFilePath}");
        }
        else
        {
            rootObj = new JsonObject();
        }

        JsonObject targetObj = rootObj;
        foreach (string seg in nestedObjectPath)
        {
            if (targetObj[seg] is JsonObject child)
            {
                targetObj = child;
            }
            else if (targetObj[seg] == null)
            {
                var created = new JsonObject();
                targetObj[seg] = created;
                targetObj = created;
            }
            else
            {
                throw new InvalidOperationException($"配置键 '{seg}' 不是对象，已中止写入以保护原文件");
            }
        }

        string backupFile = Path.Combine(_backupDir, $"{backupKey}.backup.json");
        if (!File.Exists(backupFile))
        {
            var bak = new JsonTakeoverBackup
            {
                TargetPath = targetFilePath,
                FileExistedBefore = fileExisted
            };
            foreach (string key in updates.Keys)
            {
                bool existed = targetObj.TryGetPropertyValue(key, out var existingNode);
                bak.Keys[key] = new BackupEntry
                {
                    Existed = existed,
                    RawJson = existed ? existingNode?.ToJsonString() : null
                };
            }
            File.WriteAllText(backupFile, JsonSerializer.Serialize(bak, WriteJsonOpts), new UTF8Encoding(false));
        }

        if (JsoncPatcher.TryPatchObjectInPlace(rawBefore, nestedObjectPath, updates, out string patchedJsonc))
        {
            File.WriteAllText(targetFilePath, patchedJsonc, new UTF8Encoding(false));
            return;
        }

        foreach (var kv in updates)
        {
            targetObj[kv.Key] = kv.Value?.DeepClone();
        }

        File.WriteAllText(targetFilePath, rootObj.ToJsonString(WriteJsonOpts), new UTF8Encoding(false));
    }

    private bool RestoreJsonObjectFromBackup(string backupKey, string[] nestedObjectPath)
    {
        string backupFile = Path.Combine(_backupDir, $"{backupKey}.backup.json");
        if (!File.Exists(backupFile)) return false;

        var bak = JsonSerializer.Deserialize<JsonTakeoverBackup>(File.ReadAllText(backupFile), WriteJsonOpts);
        if (bak == null || string.IsNullOrWhiteSpace(bak.TargetPath)) return false;

        if (File.Exists(bak.TargetPath))
        {
            string rawCurrent = File.ReadAllText(bak.TargetPath);
            if (JsoncPatcher.TryRestorePropertiesInPlace(rawCurrent, nestedObjectPath, bak.Keys, out string restoredJsonc))
            {
                if (!bak.FileExistedBefore && JsoncPatcher.IsEmptyJsonObject(restoredJsonc))
                {
                    File.Delete(bak.TargetPath);
                }
                else
                {
                    File.WriteAllText(bak.TargetPath, restoredJsonc, new UTF8Encoding(false));
                }
            }
            else
            {
                var rootObj = JsonNode.Parse(rawCurrent, null, JsonDocOpts) as JsonObject;
                if (rootObj != null)
                {
                    JsonObject? targetObj = rootObj;
                    foreach (string seg in nestedObjectPath)
                    {
                        targetObj = targetObj?[seg] as JsonObject;
                    }

                    if (targetObj != null)
                    {
                        foreach (var kv in bak.Keys)
                        {
                            if (!kv.Value.Existed)
                            {
                                targetObj.Remove(kv.Key);
                            }
                            else
                            {
                                targetObj[kv.Key] = kv.Value.RawJson == null
                                    ? null
                                    : JsonNode.Parse(kv.Value.RawJson, null, JsonDocOpts);
                            }
                        }

                        if (!bak.FileExistedBefore && rootObj.Count == 0)
                        {
                            File.Delete(bak.TargetPath);
                        }
                        else
                        {
                            File.WriteAllText(bak.TargetPath, rootObj.ToJsonString(WriteJsonOpts), new UTF8Encoding(false));
                        }
                    }
                }
            }
        }

        File.Delete(backupFile);
        return true;
    }

    private static string BuildPowerShellProbeBlock(int port, string proxyHttp, string proxySocks, string noProxy)
    {
        return string.Join("\r\n",
        [
            ManagedBlockStart,
            "try {",
            "  $aphTcp = New-Object System.Net.Sockets.TcpClient",
            $"  $aphWait = $aphTcp.BeginConnect('127.0.0.1', {port}, $null, $null)",
            "  if ($aphWait.AsyncWaitHandle.WaitOne(150) -and $aphTcp.Connected) {",
            $"    $env:HTTP_PROXY = '{EscapePwshSingleQuoted(proxyHttp)}'",
            $"    $env:HTTPS_PROXY = '{EscapePwshSingleQuoted(proxyHttp)}'",
            $"    $env:ALL_PROXY = '{EscapePwshSingleQuoted(proxySocks)}'",
            $"    $env:NO_PROXY = '{EscapePwshSingleQuoted(noProxy)}'",
            "  }",
            "  $aphTcp.Close()",
            "} catch {}",
            ManagedBlockEnd
        ]);
    }

    private static string UpsertManagedBlockInPowerShell(string raw, string block)
    {
        string cleaned = StripManagedBlock(raw);
        var match = Regex.Match(cleaned, @"^(\$ErrorActionPreference[^\r\n]*\r?\n)", RegexOptions.Multiline);
        if (match.Success)
        {
            int insertPos = match.Index + match.Length;
            return cleaned[..insertPos] + block + "\r\n" + cleaned[insertPos..].TrimStart('\r', '\n');
        }
        return block + "\r\n" + cleaned.TrimStart('\r', '\n');
    }

    private static string StripManagedBlock(string raw)
    {
        string pattern = Regex.Escape(ManagedBlockStart) + @"[\s\S]*?" + Regex.Escape(ManagedBlockEnd) + @"(\r?\n)?";
        return Regex.Replace(raw, pattern, string.Empty, RegexOptions.Multiline);
    }

    private string WriteMacLauncherScript(AppSeat seat, string title, string cliHint, string? profileDir = null)
    {
        Directory.CreateDirectory(_launchersDir);
        string path = Path.Combine(_launchersDir, $"open-{seat.Id.Replace(":", "_")}.command");
        string proxyHttp = $"http://127.0.0.1:{seat.LocalPort}";
        string proxySocks = $"socks5h://127.0.0.1:{seat.LocalPort}";
        string escapedProfileDir = EscapeBashDoubleQuoted(profileDir ?? string.Empty);
        string profileExports = string.IsNullOrWhiteSpace(profileDir)
            ? string.Empty
            : $"export CLAUDE_CONFIG_DIR=\"{escapedProfileDir}\"\nexport CODEX_HOME=\"{escapedProfileDir}\"\nexport GEMINI_CLI_HOME=\"{escapedProfileDir}\"\nexport XDG_CONFIG_HOME=\"{escapedProfileDir}\"\n";
        string script =
            "#!/bin/bash\n" +
            $"export HTTP_PROXY=\"{EscapeBashDoubleQuoted(proxyHttp)}\"\n" +
            $"export HTTPS_PROXY=\"{EscapeBashDoubleQuoted(proxyHttp)}\"\n" +
            $"export ALL_PROXY=\"{EscapeBashDoubleQuoted(proxySocks)}\"\n" +
            "export NO_PROXY=\"" + EscapeBashDoubleQuoted(BuildEffectiveNoProxy(seat, true)) + "\"\n" +
            profileExports +
            $"echo \"[Agent Proxy Hub] {EscapeBashDoubleQuoted(title)} 独立专线已挂载 -> {EscapeBashDoubleQuoted(proxyHttp)}\"\n" +
            $"echo \"输入 {EscapeBashDoubleQuoted(cliHint)} 即可走专属出口通道。\"\n" +
            "exec $SHELL -l\n";
        File.WriteAllText(path, script, new UTF8Encoding(false));
        EnsureUnixExecutable(path);
        return path;
    }

    private static void EnsureUnixExecutable(string path)
    {
        if (OperatingSystem.IsWindows()) return;
        try
        {
            File.SetUnixFileMode(path,
                UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute |
                UnixFileMode.GroupRead | UnixFileMode.GroupExecute |
                UnixFileMode.OtherRead | UnixFileMode.OtherExecute);
        }
        catch { }
    }

    private static string EscapePwshSingleQuoted(string input) =>
        (input ?? string.Empty).Replace("'", "''", StringComparison.Ordinal);

    private static string EscapeBashDoubleQuoted(string input) =>
        (input ?? string.Empty)
            .Replace("\\", "\\\\", StringComparison.Ordinal)
            .Replace("\"", "\\\"", StringComparison.Ordinal)
            .Replace("$", "\\$", StringComparison.Ordinal)
            .Replace("`", "\\`", StringComparison.Ordinal);

    private static void AppendSplitArgs(ProcessStartInfo psi, string? extraArgs)
    {
        if (string.IsNullOrWhiteSpace(extraArgs)) return;
        var current = new StringBuilder();
        char quote = '\0';
        for (int i = 0; i < extraArgs.Length; i++)
        {
            char c = extraArgs[i];
            if (quote != '\0')
            {
                if (c == quote)
                {
                    quote = '\0';
                }
                else
                {
                    current.Append(c);
                }
                continue;
            }

            if (c is '"' or '\'')
            {
                quote = c;
                continue;
            }

            if (char.IsWhiteSpace(c))
            {
                if (current.Length > 0)
                {
                    psi.ArgumentList.Add(current.ToString());
                    current.Clear();
                }
                continue;
            }

            current.Append(c);
        }

        if (current.Length > 0)
            psi.ArgumentList.Add(current.ToString());
    }

    public static string BuildEffectiveNoProxy(AppSeat seat, bool isMacOs)
    {
        var list = new List<string>(isMacOs
            ? ["localhost", "127.0.0.1", "::1", "192.168.0.0/16", "10.0.0.0/8"]
            : ["localhost", "127.0.0.1", "::1", "192.168.0.0/16", "10.0.0.0/8", "172.16.0.0/12"]);

        if (!string.IsNullOrWhiteSpace(seat.CustomNoProxy))
        {
            foreach (string raw in seat.CustomNoProxy.Split([',', ';', '\r', '\n'], StringSplitOptions.RemoveEmptyEntries))
            {
                string item = raw.Trim();
                if (!string.IsNullOrEmpty(item) && !list.Contains(item, StringComparer.OrdinalIgnoreCase))
                    list.Add(item);
            }
        }
        return string.Join(",", list);
    }

    private static string BuildChromiumBypassList(string noProxy)
    {
        var items = new List<string> { "<-loopback>" };
        foreach (string part in noProxy.Split(',', StringSplitOptions.RemoveEmptyEntries))
        {
            string p = part.Trim();
            if (p == "::1") p = "[::1]";
            if (!string.IsNullOrEmpty(p) && !items.Contains(p, StringComparer.OrdinalIgnoreCase))
                items.Add(p);
        }
        return string.Join(";", items);
    }

    private static string? ResolveCustomOrDetectedExe(AppSeat seat, Func<string?> fallback)
    {
        if (!string.IsNullOrWhiteSpace(seat.CustomExecutablePath))
        {
            string trimmed = seat.CustomExecutablePath.Trim().Trim('"');
            if (File.Exists(trimmed) || Directory.Exists(trimmed))
                return trimmed;
        }
        return fallback();
    }

    private static string ResolveWindowsPowerShellExe()
    {
        string pf7 = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "PowerShell", "7", "pwsh.exe");
        if (File.Exists(pf7)) return pf7;

        string storeAlias = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Microsoft", "WindowsApps", "pwsh.exe");
        if (File.Exists(storeAlias)) return storeAlias;

        return "powershell.exe";
    }

    /// <summary>
    /// 构造 Windows 交互式终端启动参数（PowerShell 脚本使用 UTF-16LE Base64 -EncodedCommand，
    /// 避免 wt.exe 把未转义分号拆分为多标签页或出现引号/中文编码异常）
    /// </summary>
    public static ProcessStartInfo BuildWindowsInteractiveShellStartInfo(
        string initCmd,
        string psExe,
        string? wtAliasPath = null)
    {
        string encodedCmd = Convert.ToBase64String(Encoding.Unicode.GetBytes(initCmd ?? string.Empty));
        if (!string.IsNullOrWhiteSpace(wtAliasPath))
        {
            var wtPsi = new ProcessStartInfo(wtAliasPath) { UseShellExecute = true };
            wtPsi.ArgumentList.Add("-w");
            wtPsi.ArgumentList.Add("new");
            wtPsi.ArgumentList.Add(psExe);
            wtPsi.ArgumentList.Add("-NoExit");
            wtPsi.ArgumentList.Add("-NoProfile");
            wtPsi.ArgumentList.Add("-EncodedCommand");
            wtPsi.ArgumentList.Add(encodedCmd);
            return wtPsi;
        }

        var termPsi = new ProcessStartInfo(psExe) { UseShellExecute = true };
        termPsi.ArgumentList.Add("-NoExit");
        termPsi.ArgumentList.Add("-NoProfile");
        termPsi.ArgumentList.Add("-EncodedCommand");
        termPsi.ArgumentList.Add(encodedCmd);
        return termPsi;
    }

    private static void StartWindowsInteractiveShell(string initCmd)
    {
        string psExe = ResolveWindowsPowerShellExe();
        string wtAlias = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Microsoft", "WindowsApps", "wt.exe");

        if (File.Exists(wtAlias))
        {
            try
            {
                var wtPsi = BuildWindowsInteractiveShellStartInfo(initCmd, psExe, wtAlias);
                Process.Start(wtPsi);
                return;
            }
            catch
            {
                // 回退直接拉起 PowerShell
            }
        }

        var termPsi = BuildWindowsInteractiveShellStartInfo(initCmd, psExe, wtAliasPath: null);
        Process.Start(termPsi);
    }

    private static void ApplyProxyEnv(ProcessStartInfo psi, string httpProxy, string socksProxy, string noProxy, string? exitTimezone = null)
    {
        psi.Environment["HTTP_PROXY"] = httpProxy;
        psi.Environment["HTTPS_PROXY"] = httpProxy;
        psi.Environment["ALL_PROXY"] = socksProxy;
        psi.Environment["NO_PROXY"] = noProxy;
        if (!string.IsNullOrWhiteSpace(exitTimezone))
            psi.Environment["TZ"] = exitTimezone;
    }

    private string GetClaudeSettingsPath() => Path.Combine(_userHome, ".claude", "settings.json");

    private string GetVsCodeIdeSettingsPath(VsCodeCompatibleIdeSpec spec) => _isMacOs
        ? Path.Combine(_userHome, "Library", "Application Support", spec.RoamingFolderName, "User", "settings.json")
        : Path.Combine(_appDataRoaming, spec.RoamingFolderName, "User", "settings.json");

    private string GetZedSettingsPath()
    {
        if (!_isMacOs)
        {
            string winRoaming = Path.Combine(_appDataRoaming, "Zed", "settings.json");
            if (File.Exists(winRoaming) || Directory.Exists(Path.Combine(_appDataRoaming, "Zed")))
                return winRoaming;
        }
        return Path.Combine(_userHome, ".config", "zed", "settings.json");
    }

    private string GetAntigravityIdeSettingsPath() => _isMacOs
        ? Path.Combine(_userHome, "Library", "Application Support", "Antigravity", "User", "settings.json")
        : Path.Combine(_appDataRoaming, "Antigravity", "User", "settings.json");

    private string GetAntigravityZhLaunchScriptPath() =>
        Path.Combine(_appDataLocal, "Antigravity-Zh-Auto", "run-launch.ps1");

    private string GetAntigravityProxyLauncherPath() => Path.Combine(
        _launchersDir,
        _isMacOs ? "Start-Antigravity-Proxy.command" : "Start-Antigravity-Proxy.cmd");

    private string GetCodexLauncherPath() => Path.Combine(
        _launchersDir,
        _isMacOs ? "Start-Codex-Proxy.command" : "Start-Codex-Proxy.ps1");

    private string? ResolveAntigravityExe()
    {
        string[] candidates =
        [
            Path.Combine(_appDataLocal, "Programs", "antigravity", "Antigravity.exe"),
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Antigravity", "Antigravity.exe")
        ];
        return candidates.FirstOrDefault(File.Exists);
    }

    private string? ResolveVsCodeIdeExe(VsCodeCompatibleIdeSpec spec)
    {
        string[] candidates =
        [
            Path.Combine(_appDataLocal, "Programs", spec.WinInstallSubdir, spec.WinExeName),
            Path.Combine(_appDataLocal, "Programs", spec.RoamingFolderName, spec.WinExeName),
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), spec.WinInstallSubdir, spec.WinExeName),
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), spec.RoamingFolderName, spec.WinExeName)
        ];
        return candidates.FirstOrDefault(File.Exists);
    }

    private string? ResolveZedExe()
    {
        string[] candidates =
        [
            Path.Combine(_appDataLocal, "Programs", "Zed", "Zed.exe"),
            Path.Combine(_appDataLocal, "Zed", "bin", "zed.exe"),
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Zed", "Zed.exe")
        ];
        return candidates.FirstOrDefault(File.Exists);
    }

    /// <summary>
    /// 判断 codex.exe 是否为 OpenAI ChatGPT Desktop (MSIX) 内置的伴生子进程；
    /// 该子进程归属于 chatgpt-desktop 席位，不应被误判为独立的 Codex CLI (chatgpt 席位) 正在运行
    /// </summary>
    public static bool IsBundledDesktopCodexPath(string? processFilePath)
    {
        if (string.IsNullOrWhiteSpace(processFilePath)) return false;
        string normalized = processFilePath.Replace('/', '\\');
        return normalized.Contains(@"\WindowsApps\OpenAI.Codex", StringComparison.OrdinalIgnoreCase)
            || normalized.EndsWith(@"\app\resources\codex.exe", StringComparison.OrdinalIgnoreCase);
    }

    private static bool DefaultCheckProcessRunning(string[] processNames)
    {
        if (processNames.Length == 0) return false;
        try
        {
            HashSet<string> names;
            lock (ProcSnapshotLock)
            {
                DateTime now = DateTime.UtcNow;
                if (now > _procSnapshotExpiresUtc)
                {
                    var fresh = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                    foreach (var p in Process.GetProcesses())
                    {
                        using (p)
                        {
                            try
                            {
                                string pn = p.ProcessName;
                                if (string.IsNullOrEmpty(pn)) continue;
                                if (pn.Equals("codex", StringComparison.OrdinalIgnoreCase))
                                {
                                    string? path = null;
                                    try { path = p.MainModule?.FileName; } catch { }
                                    if (IsBundledDesktopCodexPath(path)) continue;
                                }
                                fresh.Add(pn);
                            }
                            catch { }
                        }
                    }
                    _procSnapshotNames = fresh;
                    _procSnapshotExpiresUtc = now.AddSeconds(3);
                }
                names = _procSnapshotNames;
            }

            foreach (string name in processNames)
            {
                if (names.Contains(name))
                    return true;
            }
        }
        catch { }
        return false;
    }
}
