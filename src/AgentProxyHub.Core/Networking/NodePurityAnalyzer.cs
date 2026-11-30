using System.Collections.Concurrent;
using System.Globalization;
using System.Net;
using System.Net.Http.Headers;
using System.Text.Json;
using AgentProxyHub.Core.Models;

namespace AgentProxyHub.Core.Networking;

/// <summary>
/// 线路纯净度五维量化原始输入信号（供纯函数打分与单元测试直接复用）
/// </summary>
public sealed class PurityRawSignals
{
    public string ExitIp { get; set; } = string.Empty;
    public string? Asn { get; set; }
    public string? AsnOrg { get; set; }
    public string? AsnTypeRaw { get; set; }       // isp | hosting | business | education | government
    public string? CompanyTypeRaw { get; set; }   // isp | hosting | business | education | government
    public string? CountryCode { get; set; }
    public string? AsnCountryCode { get; set; }
    public string? ExitTimezone { get; set; }
    public string? PtrRecord { get; set; }
    public bool IsDatacenter { get; set; }
    public bool IsProxy { get; set; }
    public bool IsVpn { get; set; }
    public bool IsTor { get; set; }
    public bool IsAbuser { get; set; }
    public double AbuserScoreRatio { get; set; }  // 0.0 - 1.0
    public int? IpqsFraudScore { get; set; }      // 0 - 100 (可选 IPQS API)
    public int? ProxyCheckRisk { get; set; }      // 0 - 100 (proxycheck.io)
    public string? ProxyCheckType { get; set; }   // Residential | Business | VPN | Hosting | Wireless | Education | Compromised Server
    public string? PeeringDbType { get; set; }    // Cable/DSL/ISP | NSP | Content | Enterprise | Educational/Research
    public List<string> DataSources { get; set; } = new();
    public bool AllowInsecure { get; set; }
    public List<string> AiReachability { get; set; } = new();
    public bool CloudflareChallenged { get; set; }
}

/// <summary>
/// 多源交叉验证的五维线路纯净度量化评分与席位综合风险评估引擎
/// </summary>
public sealed class NodePurityAnalyzer
{
    private static readonly string[] DatacenterKeywords =
    [
        "amazon", "amazonaws", "aws", "google cloud", "googleusercontent", "gcp", "microsoft", "azure",
        "digitalocean", "vultr", "linode", "akamai", "ovh", "hetzner", "contabo", "choopa",
        "cloudflare", "oracle", "alibaba", "aliyun", "tencent", "huawei", "scaleway", "leaseweb",
        "datacamp", "m247", "packet", "equinix", "rackspace", "hosting", "datacenter", "vps", "colo",
        "cloud", "idc", "bgp", "cdn", "server", "bage", "dmit", "bandwagon", "zenlayer",
        "xtom", "misaka", "akari", "hytron", "psychz", "quadranet", "sharktech", "cogent", "hurricane electric"
    ];

    private static readonly string[] ResidentialIspAllowlist =
    [
        "comcast", "verizon", "at&t", "charter", "spectrum", "cox communications", "videotron",
        "bell canada", "rogers", "telstra", "bt group", "virgin media", "sky uk", "deutsche telekom",
        "orange s.a", "free sas", "ntt communications", "kddi", "softbank", "chunghwa",
        "singtel", "starhub", "korea telecom", "sk broadband", "lg uplus", "vodafone"
    ];

    private static readonly string[] ResidentialPtrKeywords =
    [
        "comcast.net", "hsd1.", "verizon", "fios", "att.net", "sbcglobal", "charter.com", "spectrum",
        "cox.net", "t-mobile", "bbtec.net", "ocn.ne.jp", "so-net.ne.jp", "au-net.ne.jp", "hinet.net",
        "singnet", "starhub", "btcentralplus", "virginm.net", "telekom", "orange.fr", "free.fr",
        "videotron.ca", "modemcable", "residential", "dynamic", "cable", "fiber", "ftth", "broadband", "home."
    ];

    private static readonly HashSet<string> HighSensitivitySeatIds = new(StringComparer.OrdinalIgnoreCase)
    {
        "claude", "claude-desktop", "chatgpt", "chatgpt-desktop", "agy", "antigravity", "cursor", "codex"
    };

    private const int MaxIntelCacheEntries = 512;
    private static readonly ConcurrentDictionary<string, (PurityRawSignals Snapshot, DateTimeOffset CachedAt)> IpIntelCache = new(StringComparer.OrdinalIgnoreCase);
    private static readonly ConcurrentDictionary<string, (string? InfoType, DateTimeOffset CachedAt)> PeeringDbCache = new(StringComparer.OrdinalIgnoreCase);

    private static readonly HttpClient SharedIntelHttp = CreateSharedIntelHttpClient();

    private static HttpClient CreateSharedIntelHttpClient()
    {
        var handler = new SocketsHttpHandler
        {
            UseProxy = false,
            ConnectTimeout = TimeSpan.FromSeconds(5),
            PooledConnectionLifetime = TimeSpan.FromMinutes(2)
        };
        var client = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(7) };
        client.DefaultRequestHeaders.UserAgent.ParseAdd($"AgentProxyHub/{ProjectMetadata.Version}");
        return client;
    }

    private static void PruneIfNeeded<TValue>(ConcurrentDictionary<string, (TValue Val, DateTimeOffset CachedAt)> cache, TimeSpan maxAge)
    {
        if (cache.Count < MaxIntelCacheEntries) return;
        var cutoff = DateTimeOffset.UtcNow - maxAge;
        foreach (var kv in cache)
        {
            if (kv.Value.CachedAt < cutoff)
                cache.TryRemove(kv.Key, out _);
        }
        if (cache.Count >= MaxIntelCacheEntries)
        {
            foreach (var kv in cache.OrderBy(x => x.Value.CachedAt).Take(cache.Count - MaxIntelCacheEntries + 64))
                cache.TryRemove(kv.Key, out _);
        }
    }

    public static bool IsValidPublicExitIp(string? exitIp)
    {
        string ip = exitIp?.Trim() ?? string.Empty;
        return IPAddress.TryParse(ip, out var parsed) && !IsPrivateOrLoopback(parsed);
    }

    /// <summary>
    /// 对单个已完成基础验真（拥有有效公网 ExitIp）的节点执行多源交叉五维纯净度体检（支持 24h 缓存 + 10m 同 IP 情报去重）
    /// </summary>
    public async Task<NodePurityReport?> AnalyzeNodeAsync(
        ProxyNode node,
        IsolationSettings settings,
        CancellationToken ct = default)
    {
        if (node.IsInfoEntry || node.Protocol == ProxyProtocol.DIRECT_PHYSICAL)
            return null;

        string ip = node.ExitIp?.Trim() ?? string.Empty;
        if (!IPAddress.TryParse(ip, out var ipAddr) || IsPrivateOrLoopback(ipAddr))
            return null;

        var signals = new PurityRawSignals
        {
            ExitIp = ip,
            AllowInsecure = node.AllowInsecure,
            AiReachability = node.AiReachability?.ToList() ?? new(),
            CloudflareChallenged = DetectCloudflareChallengeFromReachability(node.AiReachability)
        };

        bool hasIpqsKey = !string.IsNullOrWhiteSpace(settings.IpqsApiKey);
        bool hasIpApiIsKey = !string.IsNullOrWhiteSpace(settings.IpApiIsKey);
        if (IpIntelCache.TryGetValue(ip, out var cached)
            && (DateTimeOffset.UtcNow - cached.CachedAt).TotalMinutes < 10
            && (!hasIpqsKey || cached.Snapshot.IpqsFraudScore.HasValue)
            && (!hasIpApiIsKey || cached.Snapshot.DataSources.Contains("ipapi.is")))
        {
            CopyIntelFields(cached.Snapshot, signals);
            return ComputePurityReport(signals);
        }

        var http = SharedIntelHttp;

        // 阶段 1：并发请求零 Key 主源 proxycheck.io + 国内高速 AliDNS PTR + 可选商业增强源（ipapi.is Key / IPQS Key）
        var proxyCheckTask = FetchProxyCheckAsync(http, ip, ct);
        var ptrTask = LookupPtrViaDohAsync(http, ipAddr, ct);
        Task<string?> ipapiFullTask = hasIpApiIsKey
            ? FetchIpApiIsAsync(http, ip, settings.IpApiIsKey!.Trim(), ct)
            : Task.FromResult<string?>(null);
        Task<int?> ipqsTask = hasIpqsKey
            ? FetchIpqsFraudScoreAsync(http, settings.IpqsApiKey!.Trim(), ip, ct)
            : Task.FromResult<int?>(null);

        await Task.WhenAll(proxyCheckTask, ptrTask, ipapiFullTask, ipqsTask).ConfigureAwait(false);

        bool gotPrimaryIntel = false;
        if (!string.IsNullOrWhiteSpace(proxyCheckTask.Result))
        {
            gotPrimaryIntel = ApplyProxyCheckResult(signals, ip, proxyCheckTask.Result);
        }

        if (!string.IsNullOrWhiteSpace(ipapiFullTask.Result))
        {
            bool gotIpApi = ApplyIpApiIsResult(signals, ipapiFullTask.Result);
            gotPrimaryIntel = gotPrimaryIntel || gotIpApi;
        }

        // 若主源均超时/不可用，则回退 HTTPS-only 的 ipwho.is（禁止明文 HTTP 情报回退以防中途篡改）
        if (!gotPrimaryIntel)
        {
            await FetchIpWhoIsFallbackAsync(http, ip, signals, ct).ConfigureAwait(false);
        }

        if (!string.IsNullOrWhiteSpace(ptrTask.Result.Ptr))
        {
            signals.PtrRecord = ptrTask.Result.Ptr;
            if (!string.IsNullOrWhiteSpace(ptrTask.Result.Source))
                signals.DataSources.Add(ptrTask.Result.Source!);
        }
        if (ipqsTask.Result.HasValue)
        {
            signals.IpqsFraudScore = ipqsTask.Result;
            signals.DataSources.Add("IPQS");
        }

        // 阶段 2：并发补充 PeeringDB（按 ASN 24h 缓存，辅助交叉验证）与 RIPEstat RIR 注册国家（广播 IP 精确判定）
        var extraTasks = new List<Task>();
        if (!string.IsNullOrWhiteSpace(signals.Asn))
        {
            extraTasks.Add(Task.Run(async () =>
            {
                string? pdbType = await FetchPeeringDbTypeAsync(http, signals.Asn!, ct).ConfigureAwait(false);
                if (!string.IsNullOrWhiteSpace(pdbType))
                {
                    signals.PeeringDbType = pdbType;
                    lock (signals.DataSources) signals.DataSources.Add("PeeringDB");
                }
            }, ct));
        }
        if (string.IsNullOrWhiteSpace(signals.AsnCountryCode))
        {
            extraTasks.Add(Task.Run(async () =>
            {
                string? rirCc = await FetchRipeRirCountryAsync(http, ip, ct).ConfigureAwait(false);
                if (!string.IsNullOrWhiteSpace(rirCc))
                {
                    signals.AsnCountryCode = rirCc;
                    lock (signals.DataSources) signals.DataSources.Add("RIPEstat");
                }
            }, ct));
        }
        if (extraTasks.Count > 0)
        {
            try { await Task.WhenAll(extraTasks).ConfigureAwait(false); } catch { }
        }

        if (signals.DataSources.Count > 0)
        {
            PruneIfNeeded(IpIntelCache, TimeSpan.FromMinutes(15));
            PruneIfNeeded(PeeringDbCache, TimeSpan.FromHours(24));
            var snap = new PurityRawSignals { ExitIp = ip };
            CopyIntelFields(signals, snap);
            IpIntelCache[ip] = (snap, DateTimeOffset.UtcNow);
        }

        return ComputePurityReport(signals);
    }

    private static void CopyIntelFields(PurityRawSignals src, PurityRawSignals dst)
    {
        dst.Asn = src.Asn;
        dst.AsnOrg = src.AsnOrg;
        dst.AsnTypeRaw = src.AsnTypeRaw;
        dst.CompanyTypeRaw = src.CompanyTypeRaw;
        dst.CountryCode = src.CountryCode;
        dst.AsnCountryCode = src.AsnCountryCode;
        dst.ExitTimezone = src.ExitTimezone;
        dst.PtrRecord = src.PtrRecord;
        dst.IsDatacenter = src.IsDatacenter;
        dst.IsProxy = src.IsProxy;
        dst.IsVpn = src.IsVpn;
        dst.IsTor = src.IsTor;
        dst.IsAbuser = src.IsAbuser;
        dst.AbuserScoreRatio = src.AbuserScoreRatio;
        dst.IpqsFraudScore = src.IpqsFraudScore;
        dst.ProxyCheckRisk = src.ProxyCheckRisk;
        dst.ProxyCheckType = src.ProxyCheckType;
        dst.PeeringDbType = src.PeeringDbType;
        dst.DataSources = src.DataSources.Distinct().ToList();
    }

    private static async Task<string?> FetchProxyCheckAsync(HttpClient http, string ip, CancellationToken ct)
    {
        try
        {
            using var resp = await http.GetAsync(
                $"https://proxycheck.io/v2/{Uri.EscapeDataString(ip)}?vpn=1&asn=1&risk=1",
                ct).ConfigureAwait(false);
            if (!resp.IsSuccessStatusCode) return null;
            string body = await resp.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
            if (string.IsNullOrWhiteSpace(body) || !body.TrimStart().StartsWith('{')) return null;
            return body;
        }
        catch { return null; }
    }

    private static bool ApplyProxyCheckResult(PurityRawSignals s, string ip, string json)
    {
        try
        {
            using var doc = JsonDocument.Parse(json);
            var root = doc.RootElement;
            string? status = GetStr(root, "status");
            if (!string.Equals(status, "ok", StringComparison.OrdinalIgnoreCase)
                && !string.Equals(status, "warning", StringComparison.OrdinalIgnoreCase))
                return false;

            if (!root.TryGetProperty(ip, out var item) || item.ValueKind != JsonValueKind.Object)
                return false;

            s.Asn = GetStr(item, "asn") ?? s.Asn;
            s.AsnOrg = GetStr(item, "organisation") ?? GetStr(item, "provider") ?? s.AsnOrg;
            s.CountryCode = GetStr(item, "isocode")?.ToUpperInvariant() ?? s.CountryCode;
            s.ExitTimezone = GetStr(item, "timezone") ?? s.ExitTimezone;
            s.ProxyCheckType = GetStr(item, "type");

            string? proxyFlag = GetStr(item, "proxy");
            if (string.Equals(proxyFlag, "yes", StringComparison.OrdinalIgnoreCase))
                s.IsProxy = true;

            if (item.TryGetProperty("risk", out var riskEl) && riskEl.ValueKind == JsonValueKind.Number)
                s.ProxyCheckRisk = Math.Clamp(riskEl.GetInt32(), 0, 100);

            string typeLower = (s.ProxyCheckType ?? "").Trim().ToLowerInvariant();
            if (typeLower is "vpn" or "socks" or "http" or "shadowsocks")
                s.IsVpn = true;
            else if (typeLower == "tor")
                s.IsTor = true;
            else if (typeLower is "hosting" or "compromised server")
                s.IsDatacenter = true;

            s.DataSources.Add("proxycheck.io");
            return true;
        }
        catch { return false; }
    }

    private static async Task<string?> FetchIpApiIsAsync(HttpClient http, string ip, string apiKey, CancellationToken ct)
    {
        try
        {
            using var resp = await http.GetAsync(
                $"https://api.ipapi.is/?q={Uri.EscapeDataString(ip)}&key={Uri.EscapeDataString(apiKey)}",
                ct).ConfigureAwait(false);
            if (!resp.IsSuccessStatusCode) return null;
            string body = await resp.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
            if (string.IsNullOrWhiteSpace(body) || !body.TrimStart().StartsWith('{')) return null;
            return body;
        }
        catch { return null; }
    }

    private static bool ApplyIpApiIsResult(PurityRawSignals s, string? json)
    {
        if (string.IsNullOrWhiteSpace(json)) return false;
        try
        {
            using var doc = JsonDocument.Parse(json);
            var root = doc.RootElement;
            bool hasFullSchema = false;

            if (root.TryGetProperty("is_datacenter", out _)) { s.IsDatacenter = s.IsDatacenter || GetBool(root, "is_datacenter"); hasFullSchema = true; }
            if (root.TryGetProperty("is_proxy", out _)) { s.IsProxy = s.IsProxy || GetBool(root, "is_proxy"); hasFullSchema = true; }
            if (root.TryGetProperty("is_vpn", out _)) { s.IsVpn = s.IsVpn || GetBool(root, "is_vpn"); hasFullSchema = true; }
            if (root.TryGetProperty("is_tor", out _)) { s.IsTor = s.IsTor || GetBool(root, "is_tor"); hasFullSchema = true; }
            if (root.TryGetProperty("is_abuser", out _)) { s.IsAbuser = s.IsAbuser || GetBool(root, "is_abuser"); hasFullSchema = true; }

            if (root.TryGetProperty("asn", out var asn))
            {
                if (asn.ValueKind == JsonValueKind.Object)
                {
                    hasFullSchema = true;
                    if (asn.TryGetProperty("asn", out var numEl))
                        s.Asn = numEl.ValueKind == JsonValueKind.Number ? $"AS{numEl.GetInt64()}" : numEl.GetString();
                    s.AsnOrg = GetStr(asn, "org") ?? GetStr(asn, "descr") ?? s.AsnOrg;
                    s.AsnTypeRaw = GetStr(asn, "type") ?? s.AsnTypeRaw;
                    s.AsnCountryCode = GetStr(asn, "country")?.ToUpperInvariant() ?? s.AsnCountryCode;
                    string? abStr = GetStr(asn, "abuser_score");
                    if (!string.IsNullOrWhiteSpace(abStr))
                    {
                        string numPart = abStr.Split(' ')[0];
                        if (double.TryParse(numPart, NumberStyles.Float, CultureInfo.InvariantCulture, out double r))
                            s.AbuserScoreRatio = Math.Max(s.AbuserScoreRatio, Math.Clamp(r, 0, 1));
                    }
                }
                else if (asn.ValueKind == JsonValueKind.String)
                {
                    // 兼容降级后的字符串格式 "AS5769 Videotron Ltee"
                    string raw = asn.GetString()?.Trim() ?? "";
                    if (!string.IsNullOrEmpty(raw))
                    {
                        var parts = raw.Split(' ', 2);
                        if (string.IsNullOrWhiteSpace(s.Asn)) s.Asn = parts[0];
                        if (string.IsNullOrWhiteSpace(s.AsnOrg) && parts.Length > 1) s.AsnOrg = parts[1];
                    }
                }
            }

            if (root.TryGetProperty("company", out var comp))
            {
                if (comp.ValueKind == JsonValueKind.Object)
                {
                    hasFullSchema = true;
                    s.CompanyTypeRaw = GetStr(comp, "type") ?? s.CompanyTypeRaw;
                    if (string.IsNullOrWhiteSpace(s.AsnOrg))
                        s.AsnOrg = GetStr(comp, "name");
                }
                else if (comp.ValueKind == JsonValueKind.String && string.IsNullOrWhiteSpace(s.AsnOrg))
                {
                    s.AsnOrg = comp.GetString();
                }
            }

            if (root.TryGetProperty("location", out var loc) && loc.ValueKind == JsonValueKind.Object)
            {
                s.CountryCode = GetStr(loc, "country_code")?.ToUpperInvariant() ?? s.CountryCode;
                s.ExitTimezone = GetStr(loc, "timezone") ?? s.ExitTimezone;
            }
            else if (string.IsNullOrWhiteSpace(s.ExitTimezone))
            {
                s.ExitTimezone = GetStr(root, "timezone");
            }

            if (hasFullSchema)
                s.DataSources.Add("ipapi.is");
            return hasFullSchema;
        }
        catch { return false; }
    }

    private static async Task<bool> FetchIpApiComFallbackAsync(HttpClient http, string ip, PurityRawSignals s, CancellationToken ct)
    {
        try
        {
            using var resp = await http.GetAsync(
                $"http://ip-api.com/json/{Uri.EscapeDataString(ip)}?fields=status,countryCode,timezone,isp,org,as,hosting,proxy,mobile",
                ct).ConfigureAwait(false);
            if (!resp.IsSuccessStatusCode) return false;
            string body = await resp.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
            using var doc = JsonDocument.Parse(body);
            var root = doc.RootElement;
            if (GetStr(root, "status") != "success") return false;

            s.CountryCode = GetStr(root, "countryCode")?.ToUpperInvariant() ?? s.CountryCode;
            s.ExitTimezone = GetStr(root, "timezone") ?? s.ExitTimezone;
            bool isHosting = GetBool(root, "hosting");
            bool isMobile = GetBool(root, "mobile");
            if (isHosting) s.IsDatacenter = true;
            if (GetBool(root, "proxy")) s.IsProxy = true;
            string? asField = GetStr(root, "as");
            if (!string.IsNullOrWhiteSpace(asField))
            {
                var parts = asField.Split(' ', 2);
                s.Asn ??= parts[0];
                s.AsnOrg ??= parts.Length > 1 ? parts[1] : GetStr(root, "isp");
            }
            else
            {
                s.AsnOrg ??= GetStr(root, "isp") ?? GetStr(root, "org");
            }
            // 严格避免假阳性：仅当明确 hosting=true 或 mobile=true 时才写入类型，其余留空交由多源交叉判定
            if (isHosting) s.AsnTypeRaw = "hosting";
            else if (isMobile) s.AsnTypeRaw = "isp";
            s.DataSources.Add("ip-api.com");
            return true;
        }
        catch { return false; }
    }

    private static async Task<bool> FetchIpWhoIsFallbackAsync(HttpClient http, string ip, PurityRawSignals s, CancellationToken ct)
    {
        try
        {
            using var resp = await http.GetAsync($"https://ipwho.is/{Uri.EscapeDataString(ip)}", ct).ConfigureAwait(false);
            if (!resp.IsSuccessStatusCode) return false;
            string body = await resp.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
            using var doc = JsonDocument.Parse(body);
            var root = doc.RootElement;
            if (root.TryGetProperty("success", out var okEl) && okEl.ValueKind == JsonValueKind.False)
                return false;

            s.CountryCode ??= GetStr(root, "country_code")?.ToUpperInvariant();
            if (root.TryGetProperty("timezone", out var tz) && tz.ValueKind == JsonValueKind.Object)
                s.ExitTimezone ??= GetStr(tz, "id");
            if (root.TryGetProperty("connection", out var conn) && conn.ValueKind == JsonValueKind.Object)
            {
                if (conn.TryGetProperty("asn", out var asnEl) && asnEl.ValueKind == JsonValueKind.Number)
                    s.Asn ??= $"AS{asnEl.GetInt64()}";
                s.AsnOrg ??= GetStr(conn, "org") ?? GetStr(conn, "isp");
            }
            if (!string.IsNullOrWhiteSpace(s.Asn) || !string.IsNullOrWhiteSpace(s.CountryCode))
            {
                s.DataSources.Add("ipwho.is");
                return true;
            }
            return false;
        }
        catch { return false; }
    }

    private static async Task<string?> FetchPeeringDbTypeAsync(HttpClient http, string asnRaw, CancellationToken ct)
    {
        string num = asnRaw.Trim().TrimStart('A', 'S', 'a', 's');
        if (!long.TryParse(num, out long asnNum) || asnNum <= 0)
            return null;

        string key = asnNum.ToString(CultureInfo.InvariantCulture);
        if (PeeringDbCache.TryGetValue(key, out var cached)
            && (DateTimeOffset.UtcNow - cached.CachedAt).TotalHours < 24)
            return cached.InfoType;

        try
        {
            using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            cts.CancelAfter(TimeSpan.FromSeconds(4));
            using var resp = await http.GetAsync($"https://www.peeringdb.com/api/net?asn={key}", cts.Token).ConfigureAwait(false);
            if (!resp.IsSuccessStatusCode) return null;
            string body = await resp.Content.ReadAsStringAsync(cts.Token).ConfigureAwait(false);
            using var doc = JsonDocument.Parse(body);
            string? infoType = null;
            if (doc.RootElement.TryGetProperty("data", out var data)
                && data.ValueKind == JsonValueKind.Array
                && data.GetArrayLength() > 0)
            {
                infoType = GetStr(data[0], "info_type");
            }
            PeeringDbCache[key] = (infoType, DateTimeOffset.UtcNow);
            return infoType;
        }
        catch { return null; }
    }

    private static async Task<string?> FetchRipeRirCountryAsync(HttpClient http, string ip, CancellationToken ct)
    {
        try
        {
            using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            cts.CancelAfter(TimeSpan.FromSeconds(3.5));
            using var resp = await http.GetAsync(
                $"https://stat.ripe.net/data/rir/data.json?resource={Uri.EscapeDataString(ip)}",
                cts.Token).ConfigureAwait(false);
            if (!resp.IsSuccessStatusCode) return null;
            string body = await resp.Content.ReadAsStringAsync(cts.Token).ConfigureAwait(false);
            using var doc = JsonDocument.Parse(body);
            if (doc.RootElement.TryGetProperty("data", out var data)
                && data.TryGetProperty("rirs", out var rirs)
                && rirs.ValueKind == JsonValueKind.Array
                && rirs.GetArrayLength() > 0)
            {
                string? cc = GetStr(rirs[0], "country")?.Trim().ToUpperInvariant();
                if (!string.IsNullOrEmpty(cc) && cc.Length == 2)
                    return cc;
            }
        }
        catch { }
        return null;
    }

    private static async Task<(string? Ptr, string? Source)> LookupPtrViaDohAsync(HttpClient http, IPAddress ip, CancellationToken ct)
    {
        if (ip.AddressFamily != System.Net.Sockets.AddressFamily.InterNetwork)
            return (null, null);

        byte[] b = ip.GetAddressBytes();
        string ptrName = $"{b[3]}.{b[2]}.{b[1]}.{b[0]}.in-addr.arpa";

        // 优先走国内低延迟阿里 DoH，失败再回退 Cloudflare DoH
        string? aliPtr = await QueryDohPtrEndpointAsync(http, $"https://dns.alidns.com/resolve?name={ptrName}&type=12", ct).ConfigureAwait(false);
        if (!string.IsNullOrWhiteSpace(aliPtr))
            return (aliPtr, "AliDNS PTR");

        string? cfPtr = await QueryDohPtrEndpointAsync(http, $"https://cloudflare-dns.com/dns-query?name={ptrName}&type=PTR", ct).ConfigureAwait(false);
        if (!string.IsNullOrWhiteSpace(cfPtr))
            return (cfPtr, "Cloudflare PTR");

        return (null, null);
    }

    private static async Task<string?> QueryDohPtrEndpointAsync(HttpClient http, string url, CancellationToken ct)
    {
        try
        {
            using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            cts.CancelAfter(TimeSpan.FromSeconds(3));
            using var req = new HttpRequestMessage(HttpMethod.Get, url);
            req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/dns-json"));
            using var resp = await http.SendAsync(req, cts.Token).ConfigureAwait(false);
            if (!resp.IsSuccessStatusCode) return null;
            string body = await resp.Content.ReadAsStringAsync(cts.Token).ConfigureAwait(false);
            using var doc = JsonDocument.Parse(body);
            if (doc.RootElement.TryGetProperty("Answer", out var ans) && ans.ValueKind == JsonValueKind.Array)
            {
                foreach (var item in ans.EnumerateArray())
                {
                    string? data = GetStr(item, "data");
                    if (!string.IsNullOrWhiteSpace(data))
                        return data.TrimEnd('.');
                }
            }
        }
        catch { }
        return null;
    }

    private static async Task<int?> FetchIpqsFraudScoreAsync(HttpClient http, string apiKey, string ip, CancellationToken ct)
    {
        try
        {
            string url = $"https://ipqualityscore.com/api/json/ip/{Uri.EscapeDataString(apiKey)}/{Uri.EscapeDataString(ip)}?strictness=1&allow_public_access_points=true";
            using var resp = await http.GetAsync(url, ct).ConfigureAwait(false);
            if (!resp.IsSuccessStatusCode) return null;
            string body = await resp.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
            using var doc = JsonDocument.Parse(body);
            var root = doc.RootElement;
            if (root.TryGetProperty("success", out var okEl) && okEl.ValueKind == JsonValueKind.False)
                return null;
            if (root.TryGetProperty("fraud_score", out var fs) && fs.ValueKind == JsonValueKind.Number)
                return Math.Clamp(fs.GetInt32(), 0, 100);
        }
        catch { }
        return null;
    }

    /// <summary>
    /// 纯函数五维纯净度计算引擎（0-100 分，越高越纯净；完整实现 ClashLab 权重与多源联动放大逻辑）
    /// </summary>
    public static NodePurityReport ComputePurityReport(PurityRawSignals s, DateTimeOffset? nowOverride = null)
    {
        var riskFlags = new List<string>();
        var recs = new List<string>();
        var dims = new List<NodePurityDimension>();

        // 1. 维度 1：ASN 资产层级（35 分 · 多源交叉投票 + 机房/代理一票否决防自申报造假）
        string asnTypeNorm = (s.AsnTypeRaw ?? "").Trim().ToLowerInvariant();
        string compTypeNorm = (s.CompanyTypeRaw ?? "").Trim().ToLowerInvariant();
        string pcTypeNorm = (s.ProxyCheckType ?? "").Trim().ToLowerInvariant();
        string pdbTypeNorm = (s.PeeringDbType ?? "").Trim().ToLowerInvariant();
        string orgLower = (s.AsnOrg ?? "").ToLowerInvariant();
        string ptrLowerPre = (s.PtrRecord ?? "").Trim().ToLowerInvariant();
        bool orgIsKnownResIsp = ResidentialIspAllowlist.Any(k => orgLower.Contains(k, StringComparison.OrdinalIgnoreCase));
        bool orgLooksDc = !orgIsKnownResIsp && DatacenterKeywords.Any(k => orgLower.Contains(k, StringComparison.OrdinalIgnoreCase));
        bool ptrLooksRes = !string.IsNullOrEmpty(ptrLowerPre) && ResidentialPtrKeywords.Any(k => ptrLowerPre.Contains(k, StringComparison.OrdinalIgnoreCase));
        bool pcIsHostingOrVpn = pcTypeNorm is "hosting" or "vpn" or "compromised server" or "socks" or "http" or "shadowsocks";

        string resolvedAsnType;
        bool isDualIsp = false;
        int dim1Score;
        string dim1Detail;
        string dim1Tone;

        // 优先级 1（一票否决）：明确机房/云托管/VPN 落地或组织名命中云商特征 -> 绝不误判为住宅 ISP
        if (s.IsDatacenter || asnTypeNorm == "hosting" || pcIsHostingOrVpn || orgLooksDc)
        {
            resolvedAsnType = "hosting";
            dim1Score = 6;
            string reasonTag = pcTypeNorm == "vpn" ? "VPN/机房" : "数据中心/机房";
            dim1Detail = $"{reasonTag} ASN ({s.AsnOrg ?? s.Asn ?? "Hosting"})";
            dim1Tone = "critical";
            riskFlags.Add(pcTypeNorm == "vpn" ? "VPN/代理机房段" : "数据中心机房 IP");
            recs.Add("该节点属于机房或 VPN/云托管 ASN，主力 ChatGPT / Claude 建议优先改绑原生住宅 ISP 节点，或仅作备用容灾。");
        }
        // 优先级 2（真住宅 ISP）：不得命中代理/VPN/Tor 标记，且必须有至少一个可信正向住宅证据
        else if (!s.IsProxy && !s.IsVpn && !s.IsTor
            && (asnTypeNorm == "isp"
                || pcTypeNorm is "residential" or "wireless"
                || (pdbTypeNorm.Contains("cable/dsl/isp", StringComparison.Ordinal) && ptrLooksRes)))
        {
            isDualIsp = asnTypeNorm == "isp" && compTypeNorm == "isp";
            resolvedAsnType = isDualIsp ? "dual_isp" : "isp";
            dim1Score = isDualIsp ? 35 : 30;
            dim1Detail = isDualIsp
                ? $"原生双 ISP 住宅 ({s.AsnOrg ?? s.Asn ?? "ISP"})"
                : $"ISP 住宅宽带 ({s.AsnOrg ?? s.Asn ?? "ISP"})";
            dim1Tone = "ok";
        }
        // 优先级 3（教育/科研/政府网）
        else if (asnTypeNorm is "education" or "government"
            || pcTypeNorm == "education"
            || pdbTypeNorm.Contains("educational", StringComparison.Ordinal))
        {
            resolvedAsnType = "education";
            dim1Score = 28;
            dim1Detail = $"教育/机构网 ({s.AsnOrg ?? s.Asn ?? asnTypeNorm})";
            dim1Tone = "ok";
        }
        // 优先级 4（商业宽带 / Tier-1 骨干 NSP / CDN 内容网，如 Level 3 / Lumen）
        else if (asnTypeNorm == "business" || compTypeNorm == "business"
            || pcTypeNorm == "business"
            || pdbTypeNorm is "nsp" or "content" or "enterprise")
        {
            resolvedAsnType = "business";
            dim1Score = 18;
            string subTag = pdbTypeNorm == "nsp" ? "骨干网/商宽" : (pdbTypeNorm == "content" ? "内容/CDN 网" : "商业宽带");
            dim1Detail = $"{subTag} ASN ({s.AsnOrg ?? s.Asn ?? "Business"})";
            dim1Tone = "warn";
            riskFlags.Add("商业/骨干网属性");
        }
        // 优先级 5（情报未完备，禁止虚高给分）
        else
        {
            resolvedAsnType = "unknown";
            dim1Score = 14;
            dim1Detail = string.IsNullOrWhiteSpace(s.AsnOrg) ? "ASN 类型未确认（情报不足）" : $"未分类 ASN ({s.AsnOrg})";
            dim1Tone = "warn";
        }

        dims.Add(new NodePurityDimension
        {
            Key = "asn",
            Label = "ASN 资产层级",
            Score = dim1Score,
            MaxScore = 35,
            Detail = dim1Detail,
            Tone = dim1Tone
        });

        // 2. 维度 2：信誉与代理/欺诈标记（25 分，含 proxycheck risk + IPQS 多源联动放大）
        int freePenalty = 0;
        if (s.IsTor) { freePenalty += 25; riskFlags.Add("Tor 出口节点"); }
        if (s.IsAbuser) { freePenalty += 12; riskFlags.Add("历史滥用标记"); }
        if (s.IsProxy || s.IsVpn) { freePenalty += 10; riskFlags.Add("公开代理/VPN 标记"); }
        if (s.IsDatacenter) { freePenalty += 5; }
        if (s.AbuserScoreRatio > 0.01)
            freePenalty += Math.Min(8, (int)Math.Round(s.AbuserScoreRatio * 40));
        if (s.ProxyCheckRisk.HasValue)
        {
            if (s.ProxyCheckRisk.Value >= 66) { freePenalty += 10; riskFlags.Add($"高代理风险分 ({s.ProxyCheckRisk.Value})"); }
            else if (s.ProxyCheckRisk.Value >= 33) { freePenalty += 5; }
        }

        int dim2Score = Math.Max(0, 25 - freePenalty);
        bool multiSourceAmplified = false;
        string dim2Detail;

        if (s.IpqsFraudScore.HasValue)
        {
            int ipqsFs = Math.Clamp(s.IpqsFraudScore.Value, 0, 100);
            int ipqsScore = (int)Math.Round((100 - ipqsFs) * 0.25);
            // 多源一致放大：免费源已明显扣分且 IPQS FraudScore >= 60
            if (freePenalty >= 10 && ipqsFs >= 60)
            {
                multiSourceAmplified = true;
                dim2Score = Math.Max(0, Math.Min(dim2Score, ipqsScore) - 6);
                riskFlags.Add($"多源一致高危 (IPQS {ipqsFs})");
                recs.Add($"多源信誉与 IPQS (FraudScore {ipqsFs}) 均判定高危，属硬污染 IP 段，更换客户端指纹无法挽救，建议立即更换出口。");
            }
            else
            {
                dim2Score = Math.Min(dim2Score, ipqsScore);
                if (ipqsFs >= 60) riskFlags.Add($"IPQS 欺诈分 {ipqsFs}");
            }
            dim2Detail = $"IPQS FraudScore {ipqsFs} · {(s.IsProxy || s.IsVpn ? "命中代理标记" : "无公开代理记录")}";
        }
        else if (s.ProxyCheckRisk.HasValue && s.ProxyCheckRisk.Value >= 66 && (s.IsProxy || s.IsVpn || s.IsDatacenter))
        {
            multiSourceAmplified = true;
            dim2Score = Math.Max(0, dim2Score - 4);
            dim2Detail = $"proxycheck 风险分 {s.ProxyCheckRisk.Value} · 命中代理/机房标记";
        }
        else
        {
            dim2Detail = freePenalty == 0
                ? (s.ProxyCheckRisk.HasValue ? $"proxycheck 风险分 {s.ProxyCheckRisk.Value} · 无黑名单记录" : "无代理/滥用/Tor 黑名单记录")
                : string.Join(" · ", riskFlags.Take(2));
        }

        dims.Add(new NodePurityDimension
        {
            Key = "reputation",
            Label = "信誉与欺诈风险",
            Score = dim2Score,
            MaxScore = 25,
            Detail = dim2Detail,
            Tone = dim2Score >= 18 ? "ok" : (dim2Score >= 10 ? "warn" : "critical")
        });

        // 3. 维度 3：反向 DNS / PTR 特征（15 分）
        string ptrLower = (s.PtrRecord ?? "").Trim().ToLowerInvariant();
        string ptrCat;
        int dim3Score;
        string dim3Detail;
        if (!string.IsNullOrEmpty(ptrLower) && DatacenterKeywords.Any(k => ptrLower.Contains(k, StringComparison.OrdinalIgnoreCase)))
        {
            ptrCat = "datacenter";
            dim3Score = 2;
            dim3Detail = $"云托管 PTR ({s.PtrRecord})";
            riskFlags.Add("云厂商 PTR 特征");
        }
        else if (!string.IsNullOrEmpty(ptrLower) && ResidentialPtrKeywords.Any(k => ptrLower.Contains(k, StringComparison.OrdinalIgnoreCase)))
        {
            ptrCat = "residential";
            dim3Score = 15;
            dim3Detail = $"家宽客户 PTR ({s.PtrRecord})";
        }
        else
        {
            ptrCat = "neutral";
            dim3Score = 9;
            dim3Detail = string.IsNullOrEmpty(s.PtrRecord) ? "无反向 PTR 记录（中性）" : $"中性 PTR ({s.PtrRecord})";
        }

        dims.Add(new NodePurityDimension
        {
            Key = "ptr",
            Label = "反向 DNS (PTR)",
            Score = dim3Score,
            MaxScore = 15,
            Detail = dim3Detail,
            Tone = dim3Score >= 12 ? "ok" : (dim3Score >= 8 ? "warn" : "critical")
        });

        // 4. 维度 4：AI 平台实测与 Cloudflare 盾牌（15 分）
        int reachableCount = (s.AiReachability ?? []).Count(x =>
            x.Contains("ms", StringComparison.OrdinalIgnoreCase) && !x.Contains('×') && !x.Contains('✕'));
        bool cfBlocked = s.CloudflareChallenged || DetectCloudflareChallengeFromReachability(s.AiReachability);
        int dim4Score;
        string dim4Detail;
        if (cfBlocked)
        {
            dim4Score = 0;
            dim4Detail = "命中 Cloudflare 403 / 1020 拦截盾";
            riskFlags.Add("命中 CF 拦截盾");
            recs.Add("出口已触发 Cloudflare 拦截或地区封禁，建议更换纯净住宅落地。");
        }
        else if (reachableCount >= 3)
        {
            dim4Score = 15;
            dim4Detail = "Claude / ChatGPT / Antigravity 全部直通无盾";
        }
        else if (reachableCount >= 1)
        {
            dim4Score = 9;
            dim4Detail = $"部分 AI 平台可达 ({reachableCount}/3)";
        }
        else
        {
            dim4Score = 6;
            dim4Detail = "尚未完成三大 AI 平台实测";
        }

        dims.Add(new NodePurityDimension
        {
            Key = "ai_probe",
            Label = "AI 实测与 CF 盾牌",
            Score = dim4Score,
            MaxScore = 15,
            Detail = dim4Detail,
            Tone = dim4Score >= 12 ? "ok" : (dim4Score >= 6 ? "warn" : "critical")
        });

        // 5. 维度 5：地理一致性与协议安全（10 分）
        bool isBroadcast = !string.IsNullOrWhiteSpace(s.CountryCode)
            && !string.IsNullOrWhiteSpace(s.AsnCountryCode)
            && !s.CountryCode.Equals(s.AsnCountryCode, StringComparison.OrdinalIgnoreCase);

        int dim5Score = 10;
        var dim5Notes = new List<string>();
        if (isBroadcast)
        {
            dim5Score -= 4;
            riskFlags.Add($"广播 IP ({s.AsnCountryCode}→{s.CountryCode})");
            dim5Notes.Add($"广播漂移 {s.AsnCountryCode}→{s.CountryCode}");
            recs.Add("该出口为跨国广播 IP，部分风控引擎可能判定地理不一致，建议在席位开启「出口国家硬门禁」并留意登录验证。");
        }
        if (s.AllowInsecure)
        {
            dim5Score -= 6;
            riskFlags.Add("跳过 TLS 校验");
            dim5Notes.Add("跳过 TLS 证书校验");
            recs.Add("节点已启用 allowInsecure，存在中间人劫持风险，不建议承载高价值 AI 账号。");
        }
        dim5Score = Math.Max(0, dim5Score);

        dims.Add(new NodePurityDimension
        {
            Key = "consistency",
            Label = "地理与协议安全",
            Score = dim5Score,
            MaxScore = 10,
            Detail = dim5Notes.Count == 0 ? "原生归属一致 · TLS 校验严格" : string.Join(" · ", dim5Notes),
            Tone = dim5Score >= 8 ? "ok" : (dim5Score >= 5 ? "warn" : "critical")
        });

        int total = Math.Clamp(dim1Score + dim2Score + dim3Score + dim4Score + dim5Score, 0, 100);
        // 置信度计算：区分高可信多源交叉、中等单源与低置信度（情报不足时禁止虚高评成 A 级）
        var distinctSources = (s.DataSources ?? []).Distinct().ToList();
        bool hasPrimaryClassifier = !string.IsNullOrWhiteSpace(s.ProxyCheckType)
            || !string.IsNullOrWhiteSpace(s.AsnTypeRaw)
            || s.IpqsFraudScore.HasValue
            || s.IsDatacenter || s.IsProxy || s.IsVpn || s.IsTor;
        string confidence;
        if (hasPrimaryClassifier && resolvedAsnType != "unknown")
            confidence = (distinctSources.Count >= 2 || s.IpqsFraudScore.HasValue || isDualIsp) ? "high" : "medium";
        else if (resolvedAsnType != "unknown" || !string.IsNullOrWhiteSpace(s.Asn))
            confidence = "medium";
        else
            confidence = "low";

        if (confidence == "low")
        {
            total = Math.Min(total, 58);
            riskFlags.Add("情报源受限，置信度偏低");
            recs.Add("本次体检未能从主情报源获取完整 ASN 分类，分数已做保守封顶；建议稍后重试或配置可选 ipapi.is / IPQS Key。");
        }

        // 若命中 Tor 或 Cloudflare 拦截盾，最高封顶 38 分（强制 C 级告警）
        if (s.IsTor || cfBlocked)
            total = Math.Min(total, 38);

        string grade;
        string gradeLabel;
        string tone;
        if (total >= 85) { grade = "S"; gradeLabel = "原生纯净"; tone = "ok"; }
        else if (total >= 65) { grade = "A"; gradeLabel = "良好可用"; tone = "indigo"; }
        else if (total >= 40) { grade = "B"; gradeLabel = confidence == "low" ? "情报不足" : "机房中危"; tone = "warn"; }
        else { grade = "C"; gradeLabel = "高危污染"; tone = "critical"; }

        if (recs.Count == 0 && total >= 85)
            recs.Add("出口纯净度极佳，适合绑定主力 ChatGPT / Claude / Antigravity 席位并保持一席一 IP 隔离。");

        return new NodePurityReport
        {
            Score = total,
            Grade = grade,
            GradeLabel = gradeLabel,
            Tone = tone,
            Asn = s.Asn,
            AsnOrg = s.AsnOrg,
            AsnType = resolvedAsnType,
            IsDualIsp = isDualIsp,
            PtrRecord = s.PtrRecord,
            PtrCategory = ptrCat,
            CountryCode = s.CountryCode,
            AsnCountryCode = s.AsnCountryCode,
            IsBroadcastIp = isBroadcast,
            ExitTimezone = s.ExitTimezone,
            IsProxyOrVpn = s.IsProxy || s.IsVpn,
            IsTor = s.IsTor,
            IsAbuser = s.IsAbuser,
            IpqsFraudScore = s.IpqsFraudScore,
            ProxyCheckRisk = s.ProxyCheckRisk,
            PeeringDbType = s.PeeringDbType,
            Confidence = confidence,
            DataSources = distinctSources,
            MultiSourceAmplified = multiSourceAmplified,
            CloudflareChallenged = cfBlocked,
            RiskFlags = riskFlags.Distinct().ToList(),
            Recommendations = recs.Distinct().ToList(),
            Dimensions = dims,
            CheckedAt = nowOverride ?? DateTimeOffset.Now
        };
    }

    /// <summary>
    /// 评估所有活跃席位的综合风控告警（高危节点绑定 + 同出口 IP 多开冲突 + 时区偏差 + 池内最佳纯净节点推荐）
    /// </summary>
    public static List<SeatRiskAlertDto> EvaluateSeatRisks(
        IReadOnlyList<AppSeat> seats,
        IReadOnlyList<ManagedAppInstance> instances,
        IReadOnlyList<ProxyNode> nodes,
        TimeZoneInfo? localTzOverride = null)
    {
        var nodeById = nodes
            .GroupBy(n => n.Id, StringComparer.OrdinalIgnoreCase)
            .ToDictionary(g => g.Key, g => g.First(), StringComparer.OrdinalIgnoreCase);
        var allSeats = seats.ToList();
        foreach (var inst in instances)
        {
            var baseSeat = seats.FirstOrDefault(s => s.Id.Equals(inst.BaseSeatId, StringComparison.OrdinalIgnoreCase));
            if (baseSeat != null) allSeats.Add(inst.ToVirtualSeat(baseSeat));
        }

        // 统计同一公网 ExitIp 被哪些已启用席位共用（按 SeatId 去重，避免同名多开席位被误滤）
        var exitIpToSeats = new Dictionary<string, List<(string SeatId, string SeatName)>>(StringComparer.OrdinalIgnoreCase);
        foreach (var seat in allSeats.Where(s => s.Enabled))
        {
            if (string.IsNullOrWhiteSpace(seat.BoundNodeId) || !nodeById.TryGetValue(seat.BoundNodeId, out var bn))
                continue;
            if (bn.Protocol == ProxyProtocol.DIRECT_PHYSICAL) continue;
            string ip = bn.ExitIp?.Trim() ?? "";
            if (!IPAddress.TryParse(ip, out var parsedIp) || IsPrivateOrLoopback(parsedIp)) continue;
            if (!exitIpToSeats.TryGetValue(ip, out var list))
            {
                list = new List<(string SeatId, string SeatName)>();
                exitIpToSeats[ip] = list;
            }
            list.Add((seat.Id, seat.Name));
        }

        // 挑选线路池中分数最高且在线的推荐纯净节点（>= 65 分）
        var bestCleanNode = nodes
            .Where(n => !n.IsInfoEntry
                        && n.Protocol != ProxyProtocol.DIRECT_PHYSICAL
                        && n.Status == "online"
                        && (!n.AllowInsecure || n.InsecureApproved)
                        && n.Purity != null
                        && n.Purity.Score >= 65)
            .OrderByDescending(n => n.Purity!.Score)
            .ThenBy(n => n.LatencyMs ?? int.MaxValue)
            .FirstOrDefault();

        var localTz = localTzOverride ?? TimeZoneInfo.Local;
        var alerts = new List<SeatRiskAlertDto>();

        foreach (var seat in allSeats)
        {
            if (string.IsNullOrWhiteSpace(seat.BoundNodeId) || !nodeById.TryGetValue(seat.BoundNodeId, out var bound))
                continue;
            if (bound.Protocol == ProxyProtocol.DIRECT_PHYSICAL)
                continue;

            var reasons = new List<string>();
            string level = "ok";
            string? tzHint = null;
            List<string> sharedSeats = new();

            bool isHighSens = HighSensitivitySeatIds.Contains(seat.Id.Split(":inst:")[0]);
            var purity = bound.Purity;

            if (purity != null)
            {
                if (purity.Score < 40 || purity.CloudflareChallenged || purity.IsTor)
                {
                    level = "critical";
                    reasons.Add($"当前出口纯净度仅 {purity.Score} 分 ({purity.Grade} 级 · {purity.GradeLabel})，易触发 1020 或账号风控");
                }
                else if (isHighSens && purity.Score < 65 && purity.AsnType == "hosting")
                {
                    if (level == "ok") level = "warn";
                    reasons.Add($"主力 AI 席位当前绑定了机房节点 ({purity.Score} 分)，建议优先使用原生住宅 ISP 节点");
                }

                // 时区偏差检查
                if (!string.IsNullOrWhiteSpace(purity.ExitTimezone))
                {
                    tzHint = ComputeTimezoneMismatchHint(localTz, purity.ExitTimezone);
                }
            }

            if (seat.Enabled && !string.IsNullOrWhiteSpace(bound.ExitIp) && exitIpToSeats.TryGetValue(bound.ExitIp.Trim(), out var coSeats) && coSeats.Count > 1)
            {
                sharedSeats = coSeats
                    .Where(x => !x.SeatId.Equals(seat.Id, StringComparison.OrdinalIgnoreCase))
                    .Select(x => x.SeatName)
                    .Distinct()
                    .ToList();
                if (sharedSeats.Count > 0)
                {
                    if (level == "ok") level = "warn";
                    reasons.Add($"与 {string.Join("、", sharedSeats)} 共用同一出口 IP ({bound.ExitIp})，多号并发易增加关联风控");
                }
            }

            if (reasons.Count == 0 && string.IsNullOrEmpty(tzHint))
                continue;

            bool offerSwitch = bestCleanNode != null
                && !bestCleanNode.Id.Equals(bound.Id, StringComparison.OrdinalIgnoreCase)
                && (purity == null || bestCleanNode.Purity!.Score > purity.Score + 10);

            alerts.Add(new SeatRiskAlertDto
            {
                SeatId = seat.Id,
                Level = level,
                Summary = reasons.FirstOrDefault() ?? tzHint ?? string.Empty,
                Reasons = reasons,
                SharedExitIpSeats = sharedSeats,
                TimezoneMismatchHint = tzHint,
                RecommendedNodeId = offerSwitch ? bestCleanNode!.Id : null,
                RecommendedNodeName = offerSwitch ? bestCleanNode!.Name : null,
                RecommendedNodeScore = offerSwitch ? bestCleanNode!.Purity!.Score : null
            });
        }

        return alerts;
    }

    public static string? ComputeTimezoneMismatchHint(TimeZoneInfo localTz, string exitIanaTimezone)
    {
        try
        {
            if (!TimeZoneInfo.TryFindSystemTimeZoneById(exitIanaTimezone, out var exitTz))
            {
                if (!TimeZoneInfo.TryConvertIanaIdToWindowsId(exitIanaTimezone, out string? winId)
                    || !TimeZoneInfo.TryFindSystemTimeZoneById(winId, out exitTz))
                    return null;
            }
            var nowUtc = DateTimeOffset.UtcNow;
            double diffHours = Math.Abs((localTz.GetUtcOffset(nowUtc) - exitTz.GetUtcOffset(nowUtc)).TotalHours);
            if (diffHours >= 3)
            {
                var exitOff = exitTz.GetUtcOffset(nowUtc);
                string sign = exitOff >= TimeSpan.Zero ? "+" : "-";
                return $"本机时区与出口 {exitIanaTimezone} (UTC{sign}{(int)Math.Abs(exitOff.TotalHours)}) 相差 {diffHours:0.#}h";
            }
        }
        catch { }
        return null;
    }

    private static bool DetectCloudflareChallengeFromReachability(IReadOnlyList<string>? reachability)
    {
        if (reachability == null) return false;
        return reachability.Any(r =>
            r.Contains("1020", StringComparison.OrdinalIgnoreCase)
            || r.Contains("CF盾", StringComparison.OrdinalIgnoreCase)
            || r.Contains("Challenge", StringComparison.OrdinalIgnoreCase));
    }

    private static bool IsPrivateOrLoopback(IPAddress ip)
    {
        if (ip.IsIPv4MappedToIPv6)
            ip = ip.MapToIPv4();
        if (IPAddress.IsLoopback(ip)) return true;
        if (ip.AddressFamily == System.Net.Sockets.AddressFamily.InterNetwork)
        {
            byte[] b = ip.GetAddressBytes();
            return b[0] == 0
                || b[0] == 10
                || (b[0] == 100 && b[1] >= 64 && b[1] <= 127) // CGNAT 100.64.0.0/10
                || (b[0] == 172 && b[1] >= 16 && b[1] <= 31)
                || (b[0] == 192 && b[1] == 168)
                || (b[0] == 198 && (b[1] == 18 || b[1] == 19))
                || (b[0] == 169 && b[1] == 254);
        }
        byte[] b6 = ip.GetAddressBytes();
        bool isUla = b6.Length == 16 && (b6[0] & 0xFE) == 0xFC; // fc00::/7 唯一本地地址
        bool isUnspecified = ip.Equals(IPAddress.IPv6None);
        return ip.IsIPv6LinkLocal || ip.IsIPv6SiteLocal || isUla || isUnspecified;
    }

    private static string? GetStr(JsonElement obj, string prop)
    {
        if (obj.TryGetProperty(prop, out var el) && el.ValueKind == JsonValueKind.String)
        {
            string? s = el.GetString();
            return string.IsNullOrWhiteSpace(s) ? null : s.Trim();
        }
        return null;
    }

    private static bool GetBool(JsonElement obj, string prop)
    {
        return obj.TryGetProperty(prop, out var el) && el.ValueKind == JsonValueKind.True;
    }
}
