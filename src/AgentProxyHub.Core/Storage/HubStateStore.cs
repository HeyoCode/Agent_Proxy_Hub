using System.Text;
using System.Text.Json;
using AgentProxyHub.Core.Diagnostics;
using AgentProxyHub.Core.Models;

namespace AgentProxyHub.Core.Storage;

/// <summary>
/// 跨平台配置持久化仓库（存储于 ~/.agent-proxy-hub/state.json）
/// 首次启动时注入清晰预设 AI 席位模板，不含虚构的假节点出口数据
/// </summary>
public sealed class HubStateStore
{
    private static readonly JsonSerializerOptions JsonOpts = new()
    {
        WriteIndented = true,
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase
    };

    private readonly string _statePath;
    private readonly CredentialVault _vault;
    private readonly object _ioLock = new();

    private static readonly string[] SensitiveExtraKeys = ["obfs-password", "private_key", "preshared_key", "password"];
    private static readonly HashSet<string> SensitiveExtraKeySet = new(SensitiveExtraKeys, StringComparer.OrdinalIgnoreCase);

    private static bool IsSensitiveUsername(ProxyNode node) =>
        node.Protocol is ProxyProtocol.VLESS or ProxyProtocol.TUIC && !string.IsNullOrEmpty(node.Username);

    public HubStateStore(string? customDirectory = null)
    {
        string? envDir = Environment.GetEnvironmentVariable("AGENT_PROXY_HUB_HOME");
        string dir = !string.IsNullOrWhiteSpace(customDirectory)
            ? customDirectory
            : (!string.IsNullOrWhiteSpace(envDir)
                ? envDir.Trim()
                : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".agent-proxy-hub"));
        Directory.CreateDirectory(dir);
        _statePath = Path.Combine(dir, "state.json");
        _vault = new CredentialVault(dir);
    }

    public HubStateDocument LoadOrCreateDefault()
    {
        lock (_ioLock)
        {
            if (File.Exists(_statePath))
            {
                string json = ReadStateWithRetry(_statePath);
                try
                {
                    var doc = JsonSerializer.Deserialize<HubStateDocument>(json, JsonOpts);
                    if (doc != null)
                    {
                        bool needsMigration = DetectUnencryptedSecrets(doc);
                        DecryptSecretsInPlace(doc);
                        doc = EnsureDefaults(doc);
                        if (needsMigration)
                        {
                            try
                            {
                                Save(doc);
                            }
                            catch (Exception saveEx)
                            {
                                // 迁移回写失败不影响内存读取，绝不清空用户配置
                                HubEventLogger.Default.Warn("STORAGE", $"自动加密迁移 state.json 失败，保留已加载配置：{saveEx.Message}");
                            }
                        }
                        return doc;
                    }
                }
                catch (JsonException ex)
                {
                    // 仅当确认 JSON 损坏时备份现场，再回退默认文档；绝不无备份直接清空
                    BackupCorruptStateFile(_statePath, ex.Message);
                }
                catch (NotSupportedException ex)
                {
                    BackupCorruptStateFile(_statePath, ex.Message);
                }
            }

            var created = CreateDefaultDocument();
            Save(created);
            return created;
        }
    }

    private static string ReadStateWithRetry(string path)
    {
        int[] delaysMs = [30, 80, 150];
        Exception? lastErr = null;
        for (int attempt = 0; attempt <= delaysMs.Length; attempt++)
        {
            try
            {
                return File.ReadAllText(path);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                lastErr = ex;
                if (attempt < delaysMs.Length)
                    Thread.Sleep(delaysMs[attempt]);
            }
        }
        // 文件仍被锁或无权限时禁止静默覆写为空配置，向上抛错保护历史数据
        throw new IOException($"读取配置文件 {path} 失败（文件被占用或权限不足），已中止覆写以保护历史数据。", lastErr);
    }

    private static void BackupCorruptStateFile(string path, string reason)
    {
        try
        {
            string backupPath = $"{path}.corrupt-{DateTimeOffset.UtcNow:yyyyMMddHHmmss}.bak";
            File.Copy(path, backupPath, overwrite: true);
            HubEventLogger.Default.Warn("STORAGE", $"检测到 state.json 损坏（{reason}），已备份至 {Path.GetFileName(backupPath)} 并重建默认配置。");
        }
        catch (Exception ex)
        {
            HubEventLogger.Default.Warn("STORAGE", $"备份损坏 state.json 失败：{ex.Message}");
        }
    }

    public void Save(HubStateDocument doc)
    {
        lock (_ioLock)
        {
            RejectSymlinkPath(_statePath);
            string tmpPath = _statePath + ".tmp";
            RejectSymlinkPath(tmpPath);
            var protectedClone = CreateEncryptedClone(doc);
            string json = JsonSerializer.Serialize(protectedClone, JsonOpts);
            byte[] utf8 = Encoding.UTF8.GetBytes(json);
            if (!OperatingSystem.IsWindows())
            {
                try
                {
                    var opts = new FileStreamOptions
                    {
                        Mode = FileMode.Create,
                        Access = FileAccess.Write,
                        Share = FileShare.None,
                        UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite
                    };
                    using var fs = new FileStream(tmpPath, opts);
                    fs.Write(utf8, 0, utf8.Length);
                    fs.Flush(flushToDisk: true);
                }
                catch
                {
                    File.WriteAllBytes(tmpPath, utf8);
                    try { File.SetUnixFileMode(tmpPath, UnixFileMode.UserRead | UnixFileMode.UserWrite); } catch { }
                }
            }
            else
            {
                File.WriteAllBytes(tmpPath, utf8);
            }
            File.Move(tmpPath, _statePath, overwrite: true);
        }
    }

    private static void RejectSymlinkPath(string path)
    {
        try
        {
            if (File.Exists(path) || Directory.Exists(path))
            {
                var attrs = File.GetAttributes(path);
                if ((attrs & FileAttributes.ReparsePoint) != 0)
                    throw new IOException($"安全拦截：拒绝写入符号链接路径 {path}");
            }
        }
        catch (IOException) { throw; }
        catch { }
    }

    private static bool DetectUnencryptedSecrets(HubStateDocument doc)
    {
        foreach (var node in doc.Nodes)
        {
            if (!string.IsNullOrEmpty(node.Password) && !CredentialVault.IsEncrypted(node.Password))
                return true;
            if (IsSensitiveUsername(node) && !CredentialVault.IsEncrypted(node.Username))
                return true;
            if (node.Extra != null)
            {
                foreach (var kv in node.Extra)
                {
                    if (SensitiveExtraKeySet.Contains(kv.Key) && !string.IsNullOrEmpty(kv.Value) && !CredentialVault.IsEncrypted(kv.Value))
                        return true;
                }
            }
        }
        foreach (var sub in doc.Subscriptions)
        {
            if (!string.IsNullOrEmpty(sub.Url) && !CredentialVault.IsEncrypted(sub.Url))
                return true;
            if (!string.IsNullOrEmpty(sub.ProxyUrl) && !CredentialVault.IsEncrypted(sub.ProxyUrl))
                return true;
        }
        if (doc.Preferences != null)
        {
            if (!string.IsNullOrEmpty(doc.Preferences.WebDavPassword) && !CredentialVault.IsEncrypted(doc.Preferences.WebDavPassword))
                return true;
            if (!string.IsNullOrEmpty(doc.Preferences.WebDavSyncPassphrase) && !CredentialVault.IsEncrypted(doc.Preferences.WebDavSyncPassphrase))
                return true;
        }
        if (doc.Isolation != null && !string.IsNullOrEmpty(doc.Isolation.IpqsApiKey) && !CredentialVault.IsEncrypted(doc.Isolation.IpqsApiKey))
            return true;
        if (doc.Isolation != null && !string.IsNullOrEmpty(doc.Isolation.IpApiIsKey) && !CredentialVault.IsEncrypted(doc.Isolation.IpApiIsKey))
            return true;
        return false;
    }

    private void DecryptSecretsInPlace(HubStateDocument doc)
    {
        doc.Subscriptions ??= new();
        doc.Instances ??= new();
        doc.Preferences ??= new();
        doc.QuotaSettings ??= new();
        doc.QuotaSettings.SeatRules ??= new(StringComparer.OrdinalIgnoreCase);
        foreach (var node in doc.Nodes)
        {
            if (!string.IsNullOrEmpty(node.Password))
            {
                node.Password = _vault.Unprotect(node.Password);
                node.HasCredential = !string.IsNullOrEmpty(node.Password);
            }
            if (IsSensitiveUsername(node))
            {
                node.Username = _vault.Unprotect(node.Username);
                if (!string.IsNullOrEmpty(node.Username)) node.HasCredential = true;
            }
            if (node.Extra != null)
            {
                foreach (string k in node.Extra.Keys.ToList())
                {
                    if (SensitiveExtraKeySet.Contains(k) && node.Extra.TryGetValue(k, out string? v) && !string.IsNullOrEmpty(v))
                    {
                        node.Extra[k] = _vault.Unprotect(v);
                        if (!string.IsNullOrEmpty(node.Extra[k])) node.HasCredential = true;
                    }
                }
            }
        }
        foreach (var sub in doc.Subscriptions)
        {
            sub.Url = _vault.Unprotect(sub.Url);
            if (!string.IsNullOrEmpty(sub.ProxyUrl))
                sub.ProxyUrl = _vault.Unprotect(sub.ProxyUrl);
        }
        if (!string.IsNullOrEmpty(doc.Preferences.WebDavPassword))
        {
            doc.Preferences.WebDavPassword = _vault.Unprotect(doc.Preferences.WebDavPassword);
            doc.Preferences.HasWebDavPassword = !string.IsNullOrEmpty(doc.Preferences.WebDavPassword);
        }
        if (!string.IsNullOrEmpty(doc.Preferences.WebDavSyncPassphrase))
        {
            doc.Preferences.WebDavSyncPassphrase = _vault.Unprotect(doc.Preferences.WebDavSyncPassphrase);
            doc.Preferences.HasSyncPassphrase = !string.IsNullOrEmpty(doc.Preferences.WebDavSyncPassphrase);
        }
        if (doc.Isolation != null && !string.IsNullOrEmpty(doc.Isolation.IpqsApiKey))
        {
            doc.Isolation.IpqsApiKey = _vault.Unprotect(doc.Isolation.IpqsApiKey);
            doc.Isolation.HasIpqsApiKey = !string.IsNullOrEmpty(doc.Isolation.IpqsApiKey);
        }
        if (doc.Isolation != null && !string.IsNullOrEmpty(doc.Isolation.IpApiIsKey))
        {
            doc.Isolation.IpApiIsKey = _vault.Unprotect(doc.Isolation.IpApiIsKey);
            doc.Isolation.HasIpApiIsKey = !string.IsNullOrEmpty(doc.Isolation.IpApiIsKey);
        }
    }

    private HubStateDocument CreateEncryptedClone(HubStateDocument doc)
    {
        var pref = doc.Preferences ?? new HubUiPreferences();
        var iso = doc.Isolation ?? new IsolationSettings();
        return new HubStateDocument
        {
            Isolation = new IsolationSettings
            {
                DefaultMixedPort = iso.DefaultMixedPort,
                LockedPhysicalNicId = iso.LockedPhysicalNicId,
                AutoBypassVirtualNics = iso.AutoBypassVirtualNics,
                TlsSniRecoveryEnabled = iso.TlsSniRecoveryEnabled,
                ForceRemoteDns = iso.ForceRemoteDns,
                DirectPhysicalDohEnabled = iso.DirectPhysicalDohEnabled,
                DohServerIp = iso.DohServerIp,
                GlobalKillSwitch = iso.GlobalKillSwitch,
                EnableIpv6 = iso.EnableIpv6,
                CustomSingBoxPath = iso.CustomSingBoxPath,
                AutoHealthCheckEnabled = iso.AutoHealthCheckEnabled,
                AutoHealthCheckMinutes = iso.AutoHealthCheckMinutes,
                InjectWebRtcGuard = iso.InjectWebRtcGuard,
                AlignExitTimezoneOnLaunch = iso.AlignExitTimezoneOnLaunch,
                ExternalNetworkEnabled = iso.ExternalNetworkEnabled,
                IpqsApiKey = string.IsNullOrEmpty(iso.IpqsApiKey) ? iso.IpqsApiKey : _vault.Protect(iso.IpqsApiKey),
                HasIpqsApiKey = !string.IsNullOrEmpty(iso.IpqsApiKey) || iso.HasIpqsApiKey,
                IpApiIsKey = string.IsNullOrEmpty(iso.IpApiIsKey) ? iso.IpApiIsKey : _vault.Protect(iso.IpApiIsKey),
                HasIpApiIsKey = !string.IsNullOrEmpty(iso.IpApiIsKey) || iso.HasIpApiIsKey
            },
            HostApiPort = doc.HostApiPort,
            CustomPricings = doc.CustomPricings,
            QuotaSettings = doc.QuotaSettings ?? new(),
            Seats = doc.Seats,
            Instances = doc.Instances ?? new(),
            Preferences = new HubUiPreferences
            {
                CloseAction = pref.CloseAction,
                TrayLeftClickAction = pref.TrayLeftClickAction,
                MiniCardEnabled = pref.MiniCardEnabled,
                MiniCardX = pref.MiniCardX,
                MiniCardY = pref.MiniCardY,
                WebDavUrl = pref.WebDavUrl,
                WebDavUsername = pref.WebDavUsername,
                WebDavPassword = string.IsNullOrEmpty(pref.WebDavPassword) ? pref.WebDavPassword : _vault.Protect(pref.WebDavPassword),
                WebDavSyncPassphrase = string.IsNullOrEmpty(pref.WebDavSyncPassphrase) ? pref.WebDavSyncPassphrase : _vault.Protect(pref.WebDavSyncPassphrase),
                LastWebDavSyncAt = pref.LastWebDavSyncAt,
                HasWebDavPassword = !string.IsNullOrEmpty(pref.WebDavPassword) || pref.HasWebDavPassword,
                HasSyncPassphrase = !string.IsNullOrEmpty(pref.WebDavSyncPassphrase) || pref.HasSyncPassphrase,
                LastRunVersion = pref.LastRunVersion,
                SeatSortMode = string.Equals(pref.SeatSortMode, "manual", StringComparison.OrdinalIgnoreCase) ? "manual" : "frequency"
            },
            Subscriptions = (doc.Subscriptions ?? []).Select(s => new SubscriptionSource
            {
                Id = s.Id,
                Name = s.Name,
                Group = s.Group,
                Url = _vault.Protect(s.Url) ?? string.Empty,
                ProxyUrl = string.IsNullOrEmpty(s.ProxyUrl) ? s.ProxyUrl : _vault.Protect(s.ProxyUrl),
                AutoRefreshHours = s.AutoRefreshHours,
                LastSyncedAt = s.LastSyncedAt,
                NodeCount = s.NodeCount,
                DriftCount = s.DriftCount,
                LastError = s.LastError,
                UploadBytes = s.UploadBytes,
                DownloadBytes = s.DownloadBytes,
                TotalBytes = s.TotalBytes,
                RemainingBytes = s.RemainingBytes,
                ExpireAt = s.ExpireAt,
                ResetInDays = s.ResetInDays,
                InfoEntryCount = s.InfoEntryCount
            }).ToList(),
            Nodes = doc.Nodes.Select(n =>
            {
                Dictionary<string, string>? clonedExtra = null;
                if (n.Extra != null)
                {
                    clonedExtra = new Dictionary<string, string>(n.Extra, StringComparer.OrdinalIgnoreCase);
                    foreach (string k in SensitiveExtraKeys)
                    {
                        if (clonedExtra.TryGetValue(k, out string? v) && !string.IsNullOrEmpty(v))
                            clonedExtra[k] = _vault.Protect(v) ?? v;
                    }
                }
                return new ProxyNode
                {
                    Id = n.Id,
                    Name = n.Name,
                    Group = n.Group,
                    Protocol = n.Protocol,
                    Host = n.Host,
                    Port = n.Port,
                    Username = IsSensitiveUsername(n) ? _vault.Protect(n.Username) : n.Username,
                    Password = string.IsNullOrEmpty(n.Password) ? n.Password : _vault.Protect(n.Password),
                    HasCredential = !string.IsNullOrEmpty(n.Password) || IsSensitiveUsername(n) || n.HasCredential,
                    Method = n.Method,
                    Sni = n.Sni,
                    AllowInsecure = n.AllowInsecure,
                    InsecureApproved = n.InsecureApproved,
                    SourceSubscriptionId = n.SourceSubscriptionId,
                    Extra = clonedExtra,
                    Enabled = n.Enabled,
                    Status = n.Status,
                    LatencyMs = n.LatencyMs,
                    ExitIp = n.ExitIp,
                    IspSummary = n.IspSummary,
                    AiReachability = n.AiReachability,
                    Purity = n.Purity,
                    LastCheckedAt = n.LastCheckedAt
                };
            }).ToList()
        };
    }

    private static HubStateDocument EnsureDefaults(HubStateDocument doc)
    {
        doc.QuotaSettings ??= new();
        doc.QuotaSettings.SeatRules = doc.QuotaSettings.SeatRules != null
            ? new Dictionary<string, SeatQuotaRule>(doc.QuotaSettings.SeatRules, StringComparer.OrdinalIgnoreCase)
            : new Dictionary<string, SeatQuotaRule>(StringComparer.OrdinalIgnoreCase);

        var defaults = CreateDefaultSeats();
        if (doc.Seats.Count == 0)
        {
            doc.Seats = defaults;
            return doc;
        }

        // 无损增量补齐新增支持的内置 AI 应用席位（保留用户所有已有席位配置不动）
        var existingIds = doc.Seats.Select(s => s.Id).ToHashSet(StringComparer.OrdinalIgnoreCase);
        var usedPorts = doc.Seats.Select(s => s.LocalPort).ToHashSet();
        string defaultNodeId = doc.Nodes.FirstOrDefault()?.Id ?? "direct-phy";

        foreach (var def in defaults)
        {
            if (existingIds.Contains(def.Id)) continue;
            int port = def.LocalPort;
            while (usedPorts.Contains(port)) port++;
            def.LocalPort = port;
            def.BoundNodeId = defaultNodeId;
            def.Enabled = false;
            usedPorts.Add(port);
            doc.Seats.Add(def);
        }

        return doc;
    }

    private static HubStateDocument CreateDefaultDocument() => new()
    {
        Isolation = new IsolationSettings
        {
            DefaultMixedPort = 17890,
            AutoBypassVirtualNics = true,
            TlsSniRecoveryEnabled = true,
            ForceRemoteDns = true,
            DirectPhysicalDohEnabled = true,
            DohServerIp = "223.5.5.5",
            GlobalKillSwitch = true,
            EnableIpv6 = false
        },
        Nodes =
        [
            new ProxyNode
            {
                Id = "direct-phy",
                Name = "物理网卡直出通道（无上游代理示例）",
                Group = "本地直出",
                Protocol = ProxyProtocol.DIRECT_PHYSICAL,
                Host = "physical-nic",
                Port = 0,
                Enabled = true,
                Status = "online",
                ExitIp = "物理网卡直出",
                IspSummary = "硬件网卡直绑示例 · 建议导入您的 SOCKS5/HTTP 专线替换",
                AiReachability = ["直连通道"]
            }
        ],
        Seats = CreateDefaultSeats()
    };

    private static List<AppSeat> CreateDefaultSeats() =>
    [
        new AppSeat
        {
            Id = "claude",
            Glyph = "CL",
            Name = "Claude",
            Subtitle = "Claude Desktop + Claude Code CLI",
            ProcessWin = "claude.exe / node.exe",
            ProcessMac = "Claude.app",
            LocalPort = 17891,
            BoundNodeId = "direct-phy",
            Enabled = true,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17891 + CLI 注入",
            LaunchCommandWin = "claude",
            LaunchCommandMac = "open -a Claude"
        },
        new AppSeat
        {
            Id = "chatgpt",
            Glyph = "GP",
            Name = "ChatGPT",
            Subtitle = "Codex CLI（终端编码代理）",
            ProcessWin = "codex.exe",
            ProcessMac = "codex",
            LocalPort = 17892,
            BoundNodeId = "direct-phy",
            Enabled = true,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17892 + CLI 注入",
            LaunchCommandWin = "codex",
            LaunchCommandMac = "codex"
        },
        new AppSeat
        {
            Id = "agy",
            Glyph = "AG",
            Name = "Antigravity",
            Subtitle = "Antigravity IDE + Agent 内核",
            ProcessWin = "Antigravity.exe",
            ProcessMac = "Antigravity.app",
            LocalPort = 17893,
            BoundNodeId = "direct-phy",
            Enabled = true,
            KillSwitchEnabled = true,
            CaptureMode = "专属混合端口 :17893",
            LaunchCommandWin = "Antigravity --proxy-server=socks5://127.0.0.1:17893",
            LaunchCommandMac = "open -a Antigravity --args --proxy-server=socks5://127.0.0.1:17893"
        },
        new AppSeat
        {
            Id = "cursor",
            Glyph = "CR",
            Name = "Cursor",
            Subtitle = "AI 代码编辑器 (按需启用)",
            ProcessWin = "Cursor.exe",
            ProcessMac = "Cursor.app",
            LocalPort = 17894,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "专属混合端口 :17894",
            LaunchCommandWin = "Cursor --proxy-server=socks5://127.0.0.1:17894",
            LaunchCommandMac = "open -a Cursor --args --proxy-server=socks5://127.0.0.1:17894"
        },
        new AppSeat
        {
            Id = "claude-desktop",
            Glyph = "CD",
            Name = "Claude Desktop",
            Subtitle = "Anthropic Claude 桌面客户端（路由）",
            ProcessWin = "Claude.exe",
            ProcessMac = "Claude.app",
            LocalPort = 17895,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17895 + 桌面路由",
            LaunchCommandWin = "Claude --proxy-server=http://127.0.0.1:17895",
            LaunchCommandMac = "open -a Claude --args --proxy-server=http://127.0.0.1:17895"
        },
        new AppSeat
        {
            Id = "chatgpt-desktop",
            Glyph = "GD",
            Name = "ChatGPT Desktop",
            Subtitle = "OpenAI ChatGPT / Codex 桌面客户端（路由）",
            ProcessWin = "ChatGPT.exe",
            ProcessMac = "ChatGPT.app",
            LocalPort = 17912,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17912 + 桌面路由",
            LaunchCommandWin = "chatgpt-desktop.exe --proxy-server=http://127.0.0.1:17912",
            LaunchCommandMac = "open -a ChatGPT --args --proxy-server=http://127.0.0.1:17912"
        },
        new AppSeat
        {
            Id = "gemini-cli",
            Glyph = "GM",
            Name = "Gemini CLI",
            Subtitle = "Google Gemini 终端编码代理",
            ProcessWin = "gemini.exe / node.exe",
            ProcessMac = "gemini",
            LocalPort = 17896,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17896 + CLI 注入",
            LaunchCommandWin = "gemini",
            LaunchCommandMac = "gemini"
        },
        new AppSeat
        {
            Id = "grok-build",
            Glyph = "GK",
            Name = "Grok Build",
            Subtitle = "xAI Grok Build 编码代理",
            ProcessWin = "grok.exe / node.exe",
            ProcessMac = "grok",
            LocalPort = 17897,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17897 + CLI 注入",
            LaunchCommandWin = "grok",
            LaunchCommandMac = "grok"
        },
        new AppSeat
        {
            Id = "opencode",
            Glyph = "OC",
            Name = "OpenCode",
            Subtitle = "OpenCode 开源终端编码助手",
            ProcessWin = "opencode.exe",
            ProcessMac = "opencode",
            LocalPort = 17898,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17898 + CLI 注入",
            LaunchCommandWin = "opencode",
            LaunchCommandMac = "opencode"
        },
        new AppSeat
        {
            Id = "openclaw",
            Glyph = "CW",
            Name = "OpenClaw",
            Subtitle = "OpenClaw 自主智能体网关",
            ProcessWin = "openclaw.exe / node.exe",
            ProcessMac = "openclaw",
            LocalPort = 17899,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17899 + CLI 注入",
            LaunchCommandWin = "openclaw",
            LaunchCommandMac = "openclaw"
        },
        new AppSeat
        {
            Id = "hermes",
            Glyph = "HM",
            Name = "Hermes",
            Subtitle = "Hermes AI 代理与推理终端",
            ProcessWin = "hermes.exe",
            ProcessMac = "hermes",
            LocalPort = 17900,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17900 + CLI 注入",
            LaunchCommandWin = "hermes",
            LaunchCommandMac = "hermes"
        },
        new AppSeat
        {
            Id = "pi",
            Glyph = "PI",
            Name = "Pi",
            Subtitle = "Pi 轻量化终端编码代理",
            ProcessWin = "pi.exe / node.exe",
            ProcessMac = "pi",
            LocalPort = 17901,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17901 + CLI 注入",
            LaunchCommandWin = "pi",
            LaunchCommandMac = "pi"
        },
        new AppSeat
        {
            Id = "minimax-code",
            Glyph = "MM",
            Name = "MiniMax Code",
            Subtitle = "MiniMax 代码助手 CLI",
            ProcessWin = "minimax.exe / node.exe",
            ProcessMac = "minimax",
            LocalPort = 17902,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17902 + CLI 注入",
            LaunchCommandWin = "minimax",
            LaunchCommandMac = "minimax"
        },
        new AppSeat
        {
            Id = "kimi-code",
            Glyph = "KM",
            Name = "Kimi Code",
            Subtitle = "Moonshot Kimi Code CLI",
            ProcessWin = "kimi.exe / node.exe",
            ProcessMac = "kimi",
            LocalPort = 17903,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17903 + CLI 注入",
            LaunchCommandWin = "kimi",
            LaunchCommandMac = "kimi"
        },
        new AppSeat
        {
            Id = "deepseek-harness",
            Glyph = "DS",
            Name = "DeepSeek Harness",
            Subtitle = "DeepSeek Harness Agent CLI",
            ProcessWin = "deepseek.exe / node.exe",
            ProcessMac = "deepseek",
            LocalPort = 17904,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17904 + CLI 注入",
            LaunchCommandWin = "deepseek",
            LaunchCommandMac = "deepseek"
        },
        new AppSeat
        {
            Id = "oh-my-pi",
            Glyph = "OP",
            Name = "Oh My Pi",
            Subtitle = "Oh My Pi 增强代理框架",
            ProcessWin = "omp.exe / node.exe",
            ProcessMac = "omp",
            LocalPort = 17905,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17905 + CLI 注入",
            LaunchCommandWin = "omp",
            LaunchCommandMac = "omp"
        },
        new AppSeat
        {
            Id = "windsurf",
            Glyph = "WS",
            Name = "Windsurf",
            Subtitle = "Codeium Windsurf AI IDE",
            ProcessWin = "Windsurf.exe",
            ProcessMac = "Windsurf",
            LocalPort = 17906,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17906 + Settings 热接管",
            LaunchCommandWin = "windsurf",
            LaunchCommandMac = "Windsurf"
        },
        new AppSeat
        {
            Id = "kiro",
            Glyph = "KR",
            Name = "Kiro",
            Subtitle = "AWS Kiro Agentic AI IDE",
            ProcessWin = "Kiro.exe",
            ProcessMac = "Kiro",
            LocalPort = 17907,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17907 + Settings 热接管",
            LaunchCommandWin = "kiro",
            LaunchCommandMac = "Kiro"
        },
        new AppSeat
        {
            Id = "vscode-copilot",
            Glyph = "VC",
            Name = "VS Code Copilot",
            Subtitle = "VS Code & GitHub Copilot",
            ProcessWin = "Code.exe",
            ProcessMac = "Visual Studio Code",
            LocalPort = 17908,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17908 + Settings 热接管",
            LaunchCommandWin = "code",
            LaunchCommandMac = "Visual Studio Code"
        },
        new AppSeat
        {
            Id = "zed",
            Glyph = "ZD",
            Name = "Zed",
            Subtitle = "Zed 高性能 AI 编辑器",
            ProcessWin = "Zed.exe",
            ProcessMac = "Zed",
            LocalPort = 17909,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17909 + settings.json",
            LaunchCommandWin = "zed",
            LaunchCommandMac = "Zed"
        },
        new AppSeat
        {
            Id = "trae",
            Glyph = "TR",
            Name = "Trae",
            Subtitle = "ByteDance Trae AI IDE",
            ProcessWin = "Trae.exe",
            ProcessMac = "Trae",
            LocalPort = 17910,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17910 + Settings 热接管",
            LaunchCommandWin = "trae",
            LaunchCommandMac = "Trae"
        },
        new AppSeat
        {
            Id = "codebuddy",
            Glyph = "CB",
            Name = "CodeBuddy",
            Subtitle = "Tencent CodeBuddy IDE / CLI",
            ProcessWin = "CodeBuddy.exe / codebuddy.exe",
            ProcessMac = "CodeBuddy",
            LocalPort = 17911,
            BoundNodeId = "direct-phy",
            Enabled = false,
            KillSwitchEnabled = true,
            CaptureMode = "独立端口 :17911 + Settings & CLI",
            LaunchCommandWin = "codebuddy",
            LaunchCommandMac = "CodeBuddy"
        }
    ];
}
