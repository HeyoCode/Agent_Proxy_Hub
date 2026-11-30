using System.Security.Cryptography;
using System.Text;
using System.Text.Json.Serialization;

namespace AgentProxyHub.Core.Models;

/// <summary>
/// 支持的上游代理协议类型
/// </summary>
[JsonConverter(typeof(JsonStringEnumConverter))]
public enum ProxyProtocol
{
    SOCKS5,
    SOCKS4,
    HTTP,
    HTTPS,
    DIRECT_PHYSICAL,
    TROJAN,
    SHADOWSOCKS,
    VLESS,
    HYSTERIA2,
    TUIC,
    WIREGUARD
}

/// <summary>
/// 独立代理线路节点配置与实时状态
/// </summary>
public sealed class ProxyNode
{
    public string Id { get; set; } = Guid.NewGuid().ToString("N")[..10];
    public string Name { get; set; } = string.Empty;
    public string Group { get; set; } = "默认分组";
    public ProxyProtocol Protocol { get; set; } = ProxyProtocol.SOCKS5;
    public string Host { get; set; } = string.Empty;
    public int Port { get; set; }
    public string? Username { get; set; }
    public string? Password { get; set; }
    public bool HasCredential { get; set; }
    public string? Method { get; set; }
    public string? Sni { get; set; }
    public bool AllowInsecure { get; set; }
    /// <summary>
    /// 声明跳过证书校验的节点是否已获得用户明确风险批准
    /// </summary>
    public bool InsecureApproved { get; set; } = true;
    /// <summary>
    /// 若节点来自订阅源，记录所属订阅源 ID，用于刷新与防静默漂移检测
    /// </summary>
    public string? SourceSubscriptionId { get; set; }
    public Dictionary<string, string>? Extra { get; set; }
    public bool Enabled { get; set; } = true;

    // 验真与运行状态
    public string Status { get; set; } = "unverified"; // online | offline | unverified
    public int? LatencyMs { get; set; }
    public string ExitIp { get; set; } = "—";
    public string IspSummary { get; set; } = "待验真";
    public List<string> AiReachability { get; set; } = new() { "待验真" };
    public DateTimeOffset? LastCheckedAt { get; set; }
    /// <summary>
    /// 节点五维纯净度与风控量化报告（24h 缓存，按需体检更新）
    /// </summary>
    public NodePurityReport? Purity { get; set; }

    /// <summary>
    /// 是否需要 L2 sing-box 懒加载扩展引擎承载
    /// </summary>
    public bool RequiresSidecarEngine => Protocol is
        ProxyProtocol.VLESS or
        ProxyProtocol.HYSTERIA2 or
        ProxyProtocol.TUIC or
        ProxyProtocol.WIREGUARD;

    public string EngineKind => RequiresSidecarEngine ? "sing-box" : "native";

    /// <summary>
    /// 是否属于订阅源中夹带的流量余量、到期时间或官网公告提示伪节点（默认不在主测速表测速与绑定）
    /// </summary>
    public bool IsInfoEntry => Networking.SubscriptionTrafficParser.IsInformationalNodeName(Name);

    /// <summary>
    /// 用于去重的唯一指纹（协议 + 主机 + 端口 + 用户名/方法）
    /// </summary>
    public string Fingerprint =>
        $"{Protocol}|{Host.Trim().ToLowerInvariant()}|{Port}|{Username?.Trim() ?? string.Empty}|{Method?.Trim().ToLowerInvariant() ?? string.Empty}";

    /// <summary>
    /// 节点核心配置不可变指纹摘要（含落地主机、端口、凭据、TLS 与 L2 扩展参数，用于检测订阅刷新是否悄然更换了出口或传输参数）
    /// </summary>
    [JsonIgnore]
    public string ConfigSnapshotHash
    {
        get
        {
            string extraPart = Extra is { Count: > 0 }
                ? string.Join("&", Extra
                    .OrderBy(kv => kv.Key, StringComparer.OrdinalIgnoreCase)
                    .Select(kv => $"{kv.Key.ToLowerInvariant()}={kv.Value}"))
                : string.Empty;
            string raw = $"{Protocol}|{Host.Trim().ToLowerInvariant()}|{Port}|{Username ?? ""}|{Password ?? ""}|{Method ?? ""}|{Sni ?? ""}|{AllowInsecure}|{extraPart}";
            byte[] hash = SHA256.HashData(Encoding.UTF8.GetBytes(raw));
            return Convert.ToHexString(hash.AsSpan(0, 8)).ToLowerInvariant();
        }
    }

    /// <summary>
    /// 生成面向前端与导出接口的脱敏副本（隐藏密码与敏感扩展字段）
    /// </summary>
    public ProxyNode ToRedactedCopy()
    {
        Dictionary<string, string>? redactedExtra = null;
        bool extraHasSecret = false;
        if (Extra != null)
        {
            redactedExtra = new Dictionary<string, string>(Extra, StringComparer.OrdinalIgnoreCase);
            foreach (string key in new[] { "obfs-password", "private_key", "preshared_key", "password" })
            {
                if (redactedExtra.TryGetValue(key, out string? val) && !string.IsNullOrEmpty(val))
                {
                    redactedExtra[key] = "••••••••";
                    extraHasSecret = true;
                }
            }
        }

        return new ProxyNode
        {
            Id = Id,
            Name = Name,
            Group = Group,
            Protocol = Protocol,
            Host = Host,
            Port = Port,
            Username = Username,
            Password = null,
            HasCredential = !string.IsNullOrEmpty(Password) || HasCredential || extraHasSecret,
            Method = Method,
            Sni = Sni,
            AllowInsecure = AllowInsecure,
            InsecureApproved = InsecureApproved,
            SourceSubscriptionId = SourceSubscriptionId,
            Extra = redactedExtra,
            Enabled = Enabled,
            Status = Status,
            LatencyMs = LatencyMs,
            ExitIp = ExitIp,
            IspSummary = IspSummary,
            AiReachability = AiReachability.ToList(),
            LastCheckedAt = LastCheckedAt,
            Purity = Purity
        };
    }
}

/// <summary>
/// AI 软件独立代理席位
/// </summary>
public sealed class AppSeat
{
    public string Id { get; set; } = string.Empty;
    public string Glyph { get; set; } = "AI";
    public string Name { get; set; } = string.Empty;
    public string Subtitle { get; set; } = string.Empty;
    public string ProcessWin { get; set; } = string.Empty;
    public string ProcessMac { get; set; } = string.Empty;
    public int LocalPort { get; set; }
    public string? BoundNodeId { get; set; }
    public string? RelayNodeId { get; set; }
    /// <summary>
    /// 主绑定节点异常时的显式备用容灾节点 ID
    /// </summary>
    public string? FallbackNodeId { get; set; }
    public bool Enabled { get; set; } = true;
    public bool KillSwitchEnabled { get; set; } = true;
    public bool AllowSameGroupFailover { get; set; } = true;
    public string CaptureMode { get; set; } = "独立混合端口 + 环境变量注入";
    public string? LaunchCommandWin { get; set; }
    public string? LaunchCommandMac { get; set; }
    /// <summary>
    /// 启动前出口国家/地区硬门禁（ISO 两字母国家码，如 US / JP / SG；空值不限制）
    /// </summary>
    public string? ExpectedCountryCode { get; set; }
    /// <summary>
    /// 按应用追加的内网/私有域绕过规则（逗号分隔追加至 NO_PROXY）
    /// </summary>
    public string? CustomNoProxy { get; set; }
    /// <summary>
    /// 用户自定义指定的客户端可执行文件或 .app 路径
    /// </summary>
    public string? CustomExecutablePath { get; set; }
    /// <summary>
    /// 绑定节点时的不可变快照指纹
    /// </summary>
    public string? BoundNodeSnapshotHash { get; set; }
    /// <summary>
    /// 订阅刷新检测到对应节点已变更时置位，提醒用户确认
    /// </summary>
    public bool HasNodeDrift { get; set; }
    public int SortOrder { get; set; }
    public bool IsHidden { get; set; }
    public bool IsPinned { get; set; }

    [JsonIgnore]
    public bool IsInstance => Id.Contains(":inst:", StringComparison.Ordinal);
}

/// <summary>
/// 独立数据目录（User-Data / Config Profile）的多开应用实例
/// </summary>
public sealed class ManagedAppInstance
{
    public string Id { get; set; } = $"inst-{Guid.NewGuid():N}"[..13];
    public string BaseSeatId { get; set; } = string.Empty;
    public string Name { get; set; } = string.Empty;
    public string ProfileDir { get; set; } = string.Empty;
    public int LocalPort { get; set; }
    public string BoundNodeId { get; set; } = "direct-phy";
    public bool KillSwitchEnabled { get; set; } = true;
    public bool Enabled { get; set; } = true;
    public string? ExtraArgs { get; set; }
    public string? WorkingDirectory { get; set; }
    public DateTimeOffset? LastLaunchedAt { get; set; }

    public AppSeat ToVirtualSeat(AppSeat baseSeat) => new()
    {
        Id = $"{baseSeat.Id}:inst:{Id}",
        Glyph = baseSeat.Glyph,
        Name = $"{baseSeat.Name} · {Name}",
        Subtitle = $"多开隔离实例 · {ProfileDir}",
        ProcessWin = baseSeat.ProcessWin,
        ProcessMac = baseSeat.ProcessMac,
        LocalPort = LocalPort,
        BoundNodeId = BoundNodeId,
        Enabled = Enabled,
        KillSwitchEnabled = KillSwitchEnabled,
        CaptureMode = $"独立实例 :{LocalPort}",
        LaunchCommandWin = baseSeat.LaunchCommandWin,
        LaunchCommandMac = baseSeat.LaunchCommandMac,
        ExpectedCountryCode = baseSeat.ExpectedCountryCode,
        CustomNoProxy = baseSeat.CustomNoProxy,
        CustomExecutablePath = baseSeat.CustomExecutablePath,
        SortOrder = 900
    };
}

/// <summary>
/// 桌面客户端交互、悬浮监控窗与 WebDAV 跨机同步偏好配置
/// </summary>
public sealed class HubUiPreferences
{
    public string CloseAction { get; set; } = "minimize_to_tray"; // minimize_to_tray | exit
    public string TrayLeftClickAction { get; set; } = "toggle_flyout"; // toggle_flyout | show_main | toggle_mini
    public bool MiniCardEnabled { get; set; }
    public int? MiniCardX { get; set; }
    public int? MiniCardY { get; set; }
    public string? WebDavUrl { get; set; }
    public string? WebDavUsername { get; set; }
    public string? WebDavPassword { get; set; }
    public string? WebDavSyncPassphrase { get; set; }
    public DateTimeOffset? LastWebDavSyncAt { get; set; }
    public bool HasWebDavPassword { get; set; }
    public bool HasSyncPassphrase { get; set; }
    /// <summary>
    /// 上次运行的版本号（用于升级后首次启动弹出版本跃迁更新说明）
    /// </summary>
    public string? LastRunVersion { get; set; }
    /// <summary>
    /// 席位排序模式：frequency（默认，按使用频率自动排序） | manual（用户手动拖拽/调整顺序）
    /// </summary>
    public string SeatSortMode { get; set; } = "frequency";

    public HubUiPreferences ToRedactedCopy() => new()
    {
        CloseAction = CloseAction,
        TrayLeftClickAction = TrayLeftClickAction,
        MiniCardEnabled = MiniCardEnabled,
        MiniCardX = MiniCardX,
        MiniCardY = MiniCardY,
        WebDavUrl = WebDavUrl,
        WebDavUsername = WebDavUsername,
        WebDavPassword = string.IsNullOrEmpty(WebDavPassword) ? null : "••••••••",
        WebDavSyncPassphrase = string.IsNullOrEmpty(WebDavSyncPassphrase) ? null : "••••••••",
        LastWebDavSyncAt = LastWebDavSyncAt,
        HasWebDavPassword = !string.IsNullOrEmpty(WebDavPassword) || HasWebDavPassword,
        HasSyncPassphrase = !string.IsNullOrEmpty(WebDavSyncPassphrase) || HasSyncPassphrase,
        LastRunVersion = LastRunVersion,
        SeatSortMode = string.Equals(SeatSortMode, "manual", StringComparison.OrdinalIgnoreCase) ? "manual" : "frequency"
    };
}

/// <summary>
/// 订阅源持久化实体
/// </summary>
public sealed class SubscriptionSource
{
    public string Id { get; set; } = "sub_" + Guid.NewGuid().ToString("N")[..8];
    public string Name { get; set; } = string.Empty;
    public string Group { get; set; } = "订阅导入池";
    public string Url { get; set; } = string.Empty;
    public string? ProxyUrl { get; set; }
    public int AutoRefreshHours { get; set; } = 0; // 0 = 手动；6 = 每 6 小时后台静默刷新
    public DateTimeOffset? LastSyncedAt { get; set; }
    public int NodeCount { get; set; }
    public int DriftCount { get; set; }
    public string? LastError { get; set; }
    public long? UploadBytes { get; set; }
    public long? DownloadBytes { get; set; }
    public long? TotalBytes { get; set; }
    public long? RemainingBytes { get; set; }
    public DateTimeOffset? ExpireAt { get; set; }
    public int? ResetInDays { get; set; }
    public int InfoEntryCount { get; set; }

    public SubscriptionPublicDto ToPublicDto()
    {
        string hostHint = "未知订阅源";
        string maskedUrl = "***";
        if (Uri.TryCreate(Url, UriKind.Absolute, out var uri))
        {
            hostHint = uri.Host;
            maskedUrl = $"{uri.Scheme}://{uri.Host}/***";
        }

        return new SubscriptionPublicDto
        {
            Id = Id,
            Name = string.IsNullOrWhiteSpace(Name) ? hostHint : Name,
            Group = Group,
            HostHint = hostHint,
            MaskedUrl = maskedUrl,
            ProxyUrl = ProxyUrl,
            AutoRefreshHours = AutoRefreshHours,
            LastSyncedAt = LastSyncedAt,
            NodeCount = NodeCount,
            DriftCount = DriftCount,
            LastError = LastError,
            UploadBytes = UploadBytes,
            DownloadBytes = DownloadBytes,
            TotalBytes = TotalBytes,
            RemainingBytes = RemainingBytes,
            ExpireAt = ExpireAt,
            ResetInDays = ResetInDays,
            InfoEntryCount = InfoEntryCount
        };
    }
}

public sealed class SubscriptionPublicDto
{
    public string Id { get; set; } = string.Empty;
    public string Name { get; set; } = string.Empty;
    public string Group { get; set; } = string.Empty;
    public string HostHint { get; set; } = string.Empty;
    public string MaskedUrl { get; set; } = string.Empty;
    public string? ProxyUrl { get; set; }
    public int AutoRefreshHours { get; set; }
    public DateTimeOffset? LastSyncedAt { get; set; }
    public int NodeCount { get; set; }
    public int DriftCount { get; set; }
    public string? LastError { get; set; }
    public long? UploadBytes { get; set; }
    public long? DownloadBytes { get; set; }
    public long? TotalBytes { get; set; }
    public long? RemainingBytes { get; set; }
    public DateTimeOffset? ExpireAt { get; set; }
    public int? ResetInDays { get; set; }
    public int InfoEntryCount { get; set; }
}

/// <summary>
/// 单席位配额窗口与预算规则配置（支持自动识别、5h+周双窗、单周额度、单日额度或按美元预算）
/// </summary>
public sealed class SeatQuotaRule
{
    /// <summary>
    /// auto | subscription_windows | budget_usd | token_quota
    /// </summary>
    public string BillingMode { get; set; } = "auto";
    /// <summary>
    /// 主窗口周期分钟数（例如 300=5h、1440=日额度、10080=周额度、43200=月额度）
    /// </summary>
    public int? PrimaryWindowMinutes { get; set; }
    /// <summary>
    /// 主窗口参考上限（按 BillingMode 解释为 USD 或百万 Tokens；空或 &lt;=0 表示仅追踪实耗与重置时间）
    /// </summary>
    public double? PrimaryLimit { get; set; }
    /// <summary>
    /// 可选第二窗口周期分钟数（例如与 5h 搭配的 10080 周额度；单窗口套餐留空）
    /// </summary>
    public int? SecondaryWindowMinutes { get; set; }
    public double? SecondaryLimit { get; set; }
    public double? DailyBudgetUsd { get; set; }
    /// <summary>
    /// 可选周额度固定重置日（0=周日 .. 6=周六；留空表示近 7 日滚动累计且不伪造重置倒计时）
    /// </summary>
    public int? WeeklyResetDayOfWeek { get; set; }
    /// <summary>
    /// 可选周额度固定重置小时（0..23，本地时区）
    /// </summary>
    public int? WeeklyResetHour { get; set; }
    /// <summary>
    /// 用户显式配置的外部配额 JSON 命令（例如 "agusage --json" 或 "codexbar --json"）
    /// </summary>
    public string? ExternalCommand { get; set; }
    /// <summary>
    /// 外部配额命令轮询冷却分钟数（最小 3 分钟，默认 5 分钟）
    /// </summary>
    public int ExternalPollMinutes { get; set; } = 5;
    /// <summary>
    /// 可选「换号重置统计起点」时间戳：仅累计该时间点之后的本地用量（不影响原对话真实上下文体积）
    /// </summary>
    public DateTimeOffset? ResetSince { get; set; }
}

/// <summary>
/// 全局预算护栏与分席位配额水位配置（默认仅作视觉预警，绝不强行中断对话）
/// </summary>
public sealed class QuotaBudgetSettings
{
    public double DailyBudgetUsd { get; set; } = 0;
    public double MonthlyBudgetUsd { get; set; } = 0;
    public int WarnPercent { get; set; } = 65;
    public int CriticalPercent { get; set; } = 85;
    /// <summary>
    /// 是否启用 Claude Code 官方 OAuth 实时配额查询（默认关闭；启用后强制经由 claude 席位独立出口请求）
    /// </summary>
    public bool EnableClaudeOAuthQuota { get; set; } = false;
    /// <summary>
    /// 是否启用 GitHub Copilot 独立出口只读实时配额（默认关闭，经由 vscode-copilot 独立端口查询防串线）
    /// </summary>
    public bool EnableCopilotQuota { get; set; } = false;
    /// <summary>
    /// 是否启用 Cursor 独立出口只读实时配额（默认关闭，经由 cursor 独立端口查询防串线）
    /// </summary>
    public bool EnableCursorQuota { get; set; } = false;
    /// <summary>
    /// Claude OAuth 轮询最小间隔（分钟，最低 5 分钟防 429）
    /// </summary>
    public int ClaudeOAuthPollMinutes { get; set; } = 5;
    public Dictionary<string, SeatQuotaRule> SeatRules { get; set; } = new(StringComparer.OrdinalIgnoreCase);
}

/// <summary>
/// 席位启动前出口国家核验记录（仅保留状态与国家码，绝不输出凭据）
/// </summary>
public sealed class CountryCheckRecord
{
    public DateTimeOffset Timestamp { get; set; } = DateTimeOffset.Now;
    public string SeatId { get; set; } = string.Empty;
    public string? ExpectedCountry { get; set; }
    public string? ObservedCountry { get; set; }
    public string ExitIp { get; set; } = "—";
    public int? LatencyMs { get; set; }
    public bool Passed { get; set; }
    public string Reason { get; set; } = string.Empty;
}

/// <summary>
/// 单席位近期穿透连接审计摘要（仅保留时间、域名/SNI、路由与字节统计，零请求正文）
/// </summary>
public sealed class RecentConnectionEntry
{
    public DateTimeOffset Timestamp { get; set; } = DateTimeOffset.Now;
    public string SeatId { get; set; } = string.Empty;
    public string TargetHost { get; set; } = string.Empty;
    public int TargetPort { get; set; }
    public bool SniRecovered { get; set; }
    public string RouteSummary { get; set; } = string.Empty;
    public long BytesTx { get; set; }
    public long BytesRx { get; set; }
    public long DurationMs { get; set; }
    public string Outcome { get; set; } = "OK"; // OK | KILLSWITCH | BLOCKED_IPV6 | UNAPPROVED_TLS | FAIL
}

/// <summary>
/// 本机网络适配器信息
/// </summary>
public sealed class NetworkAdapterInfo
{
    public string Id { get; set; } = string.Empty;
    public string Name { get; set; } = string.Empty;
    public string Description { get; set; } = string.Empty;
    public int InterfaceIndex { get; set; }
    public string? IPv4Address { get; set; }
    public int IPv6InterfaceIndex { get; set; }
    public string? IPv6Address { get; set; }
    public string? GatewayAddress { get; set; }
    public string Status { get; set; } = "Down";
    public bool IsVirtualOrTunnel { get; set; }
    public string? ExclusionReason { get; set; }
    public bool IsSelected { get; set; }
}

/// <summary>
/// 网络隔离与防干扰全局配置
/// </summary>
public sealed class IsolationSettings
{
    public int DefaultMixedPort { get; set; } = 17890;
    public string? LockedPhysicalNicId { get; set; }
    public bool AutoBypassVirtualNics { get; set; } = true;
    public bool TlsSniRecoveryEnabled { get; set; } = true;
    public bool ForceRemoteDns { get; set; } = true;
    public bool DirectPhysicalDohEnabled { get; set; } = true;
    public string DohServerIp { get; set; } = "223.5.5.5";
    public bool GlobalKillSwitch { get; set; } = true;
    public bool EnableIpv6 { get; set; } = false;
    public string? CustomSingBoxPath { get; set; }
    /// <summary>
    /// 是否开启每 N 分钟后台无感自动线路健康巡检
    /// </summary>
    public bool AutoHealthCheckEnabled { get; set; } = true;
    /// <summary>
    /// 后台自动线路巡检周期（分钟，默认 5 分钟）
    /// </summary>
    public int AutoHealthCheckMinutes { get; set; } = 5;
    /// <summary>
    /// 受控启动 Chromium/Electron 类 AI 应用时默认注入防 WebRTC 泄露参数
    /// </summary>
    public bool InjectWebRtcGuard { get; set; } = true;
    /// <summary>
    /// 受控启动时是否同步注入 TZ 环境变量以对齐出口 IP 地理时区（默认关闭，按需开启）
    /// </summary>
    public bool AlignExitTimezoneOnLaunch { get; set; } = false;
    /// <summary>
    /// 全局外网探测总开关（默认开启；关闭后禁止自动更新检测与外网纯净度情报探测，仅保留纯本地功能）
    /// </summary>
    public bool ExternalNetworkEnabled { get; set; } = true;
    /// <summary>
    /// 可选用户自带 IPQualityScore (IPQS) API Key（静态 AES-256-GCM 加密落盘，前端脱敏）
    /// </summary>
    public string? IpqsApiKey { get; set; }
    public bool HasIpqsApiKey { get; set; }
    /// <summary>
    /// 可选用户自带 ipapi.is 完整版 API Key（免费注册每日 1000 次，含双 ISP 与滥用分；静态加密落盘）
    /// </summary>
    public string? IpApiIsKey { get; set; }
    public bool HasIpApiIsKey { get; set; }

    public IsolationSettings ToRedactedCopy() => new()
    {
        DefaultMixedPort = DefaultMixedPort,
        LockedPhysicalNicId = LockedPhysicalNicId,
        AutoBypassVirtualNics = AutoBypassVirtualNics,
        TlsSniRecoveryEnabled = TlsSniRecoveryEnabled,
        ForceRemoteDns = ForceRemoteDns,
        DirectPhysicalDohEnabled = DirectPhysicalDohEnabled,
        DohServerIp = DohServerIp,
        GlobalKillSwitch = GlobalKillSwitch,
        EnableIpv6 = EnableIpv6,
        CustomSingBoxPath = CustomSingBoxPath,
        AutoHealthCheckEnabled = AutoHealthCheckEnabled,
        AutoHealthCheckMinutes = AutoHealthCheckMinutes,
        InjectWebRtcGuard = InjectWebRtcGuard,
        AlignExitTimezoneOnLaunch = AlignExitTimezoneOnLaunch,
        ExternalNetworkEnabled = ExternalNetworkEnabled,
        IpqsApiKey = null,
        HasIpqsApiKey = !string.IsNullOrEmpty(IpqsApiKey) || HasIpqsApiKey,
        IpApiIsKey = null,
        HasIpApiIsKey = !string.IsNullOrEmpty(IpApiIsKey) || HasIpApiIsKey
    };
}

/// <summary>
/// 线路纯净度五维评分中的单项维度得分
/// </summary>
public sealed class NodePurityDimension
{
    public string Key { get; set; } = string.Empty;
    public string Label { get; set; } = string.Empty;
    public int Score { get; set; }
    public int MaxScore { get; set; }
    public string Detail { get; set; } = string.Empty;
    public string Tone { get; set; } = "ok"; // ok | warn | critical
}

/// <summary>
/// 线路纯净度与 AI 风控量化报告（0-100 分，越高越纯净）
/// </summary>
public sealed class NodePurityReport
{
    public int Score { get; set; }
    public string Grade { get; set; } = "B"; // S | A | B | C
    public string GradeLabel { get; set; } = "待评估";
    public string Tone { get; set; } = "indigo"; // ok | indigo | warn | critical
    public string? Asn { get; set; }
    public string? AsnOrg { get; set; }
    /// <summary>
    /// dual_isp | isp | education | business | hosting | unknown
    /// </summary>
    public string AsnType { get; set; } = "unknown";
    public bool IsDualIsp { get; set; }
    public string? PtrRecord { get; set; }
    /// <summary>
    /// residential | neutral | datacenter
    /// </summary>
    public string PtrCategory { get; set; } = "neutral";
    public string? CountryCode { get; set; }
    public string? AsnCountryCode { get; set; }
    public bool IsBroadcastIp { get; set; }
    public string? ExitTimezone { get; set; }
    public bool IsProxyOrVpn { get; set; }
    public bool IsTor { get; set; }
    public bool IsAbuser { get; set; }
    public int? IpqsFraudScore { get; set; }
    public int? ProxyCheckRisk { get; set; }
    public string? PeeringDbType { get; set; }
    /// <summary>
    /// high | medium | low（情报源交叉验证置信度）
    /// </summary>
    public string Confidence { get; set; } = "medium";
    public List<string> DataSources { get; set; } = new();
    public bool MultiSourceAmplified { get; set; }
    public bool CloudflareChallenged { get; set; }
    public List<string> RiskFlags { get; set; } = new();
    public List<string> Recommendations { get; set; } = new();
    public List<NodePurityDimension> Dimensions { get; set; } = new();
    public DateTimeOffset CheckedAt { get; set; } = DateTimeOffset.Now;
}

/// <summary>
/// 单席位综合风控预警摘要（融合节点纯净度、同出口 IP 多开冲突、时区偏差与一键换线推荐）
/// </summary>
public sealed class SeatRiskAlertDto
{
    public string SeatId { get; set; } = string.Empty;
    public string Level { get; set; } = "ok"; // ok | warn | critical
    public string Summary { get; set; } = string.Empty;
    public List<string> Reasons { get; set; } = new();
    public List<string> SharedExitIpSeats { get; set; } = new();
    public string? TimezoneMismatchHint { get; set; }
    public string? RecommendedNodeId { get; set; }
    public string? RecommendedNodeName { get; set; }
    public int? RecommendedNodeScore { get; set; }
}

/// <summary>
/// 持久化整体状态文档
/// </summary>
public sealed class HubStateDocument
{
    public IsolationSettings Isolation { get; set; } = new();
    public List<ProxyNode> Nodes { get; set; } = new();
    public List<AppSeat> Seats { get; set; } = new();
    public List<ManagedAppInstance> Instances { get; set; } = new();
    public List<SubscriptionSource> Subscriptions { get; set; } = new();
    public List<ModelPricingRule> CustomPricings { get; set; } = new();
    public QuotaBudgetSettings QuotaSettings { get; set; } = new();
    public HubUiPreferences Preferences { get; set; } = new();
    public int HostApiPort { get; set; } = 17880;

    /// <summary>
    /// 收集所有被席位（主线路 / 前置中转 / 备用容灾）与多开隔离实例引用的节点 ID
    /// </summary>
    public HashSet<string> GetReferencedNodeIds()
    {
        var ids = new HashSet<string>(StringComparer.Ordinal);
        foreach (var seat in Seats)
        {
            if (!string.IsNullOrWhiteSpace(seat.BoundNodeId)) ids.Add(seat.BoundNodeId);
            if (!string.IsNullOrWhiteSpace(seat.RelayNodeId)) ids.Add(seat.RelayNodeId);
            if (!string.IsNullOrWhiteSpace(seat.FallbackNodeId)) ids.Add(seat.FallbackNodeId);
        }
        foreach (var inst in Instances)
        {
            if (!string.IsNullOrWhiteSpace(inst.BoundNodeId)) ids.Add(inst.BoundNodeId);
        }
        return ids;
    }
}

/// <summary>
/// 批量解析单行预览结果
/// </summary>
public sealed class BatchParseItem
{
    public int LineNumber { get; set; }
    public string RawLine { get; set; } = string.Empty;
    public bool Valid { get; set; }
    public bool IsDuplicate { get; set; }
    public string? ErrorReason { get; set; }
    public ProxyNode? Node { get; set; }
}

/// <summary>
/// 批量解析响应
/// </summary>
public sealed class BatchParseResult
{
    public int TotalLines { get; set; }
    public int ValidCount { get; set; }
    public int DuplicateCount { get; set; }
    public int ErrorCount { get; set; }
    public List<BatchParseItem> Items { get; set; } = new();
}

/// <summary>
/// 单个 AI 席位的应用配置/启动器接管状态
/// </summary>
public sealed class SeatTakeoverStatus
{
    public string SeatId { get; set; } = string.Empty;
    public bool IsProcessRunning { get; set; }
    public bool SupportsConfigTakeover { get; set; } = true;
    public bool IsTakenOver { get; set; }
    public string ModeSummary { get; set; } = string.Empty;
    public string? TargetPath { get; set; }
    public string? LaunchExecutable { get; set; }
    public string StatusHint { get; set; } = string.Empty;
}

/// <summary>
/// 经由本地席位监听端口的全链路实流验真结果
/// </summary>
public sealed class TunnelVerificationResult
{
    public bool Ok { get; set; }
    public string SeatId { get; set; } = string.Empty;
    public int LocalPort { get; set; }
    public string ExitIp { get; set; } = "—";
    public int? LatencyMs { get; set; }
    public long BytesTx { get; set; }
    public long BytesRx { get; set; }
    public List<string> AiReachability { get; set; } = new();
    public string Message { get; set; } = string.Empty;
    public ProxyNode? Node { get; set; }
}

/// <summary>
/// L2 sing-box 懒加载扩展引擎运行状态
/// </summary>
public sealed class SidecarEngineStatus
{
    public bool Installed { get; set; }
    public bool Running { get; set; }
    public string? BinaryPath { get; set; }
    public string? Version { get; set; }
    public string? BinarySha256 { get; set; }
    public int ActiveL2NodeCount { get; set; }
    public string? BoundInterface { get; set; }
    public string? LastError { get; set; }
}

/// <summary>
/// 项目仓库与版本单一元数据中心
/// </summary>
public static class ProjectMetadata
{
    public const string Name = "Agent Proxy Hub";
    public const string Version = "0.8.9";
    public const string RepoOwner = "HeyoCode";
    public const string RepoName = "Agent_Proxy_Hub";
    public const string RepoSlug = "HeyoCode/Agent_Proxy_Hub";
    public const string RepoUrl = "https://github.com/HeyoCode/Agent_Proxy_Hub";
    public const string CloneUrl = "https://github.com/HeyoCode/Agent_Proxy_Hub.git";
    public const string Author = "Heyo (@HeyoCode)";
    public const string Description = "AI 专用独立出口代理与双源用量统计桌面网关 (Windows / macOS)";

    public static object ToDto() => new
    {
        name = Name,
        version = Version,
        repoOwner = RepoOwner,
        repoName = RepoName,
        repoSlug = RepoSlug,
        repoUrl = RepoUrl,
        cloneUrl = CloneUrl,
        author = Author,
        description = Description
    };
}
