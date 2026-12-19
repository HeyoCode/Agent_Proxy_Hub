//! 多源交叉验证的五维线路纯净度量化评分与席位综合风险评估引擎。
//! - 严禁明文 HTTP 情报回退（全 HTTPS-only）
//! - 共享长生命周期 `reqwest::Client` + 有界 TTL 缓存（IP 512 条 / PeeringDB 512 条）
//! - 严格过滤私网/环回/CGNAT(100.64/10)/ULA(fc00::/7)/IPv4-mapped IPv6
//! - 五维打分：ASN 资产层级(35) + 信誉欺诈(25) + 反向 PTR(15) + AI 实测与 CF 盾(15) + 地理与 TLS 安全(10)

use aph_core::{
    AppSeat, IsolationSettings, ManagedAppInstance, NodePurityDimension, NodePurityReport,
    ProjectMetadata, ProxyNode, ProxyProtocol, SeatRiskAlertDto,
};
use chrono::{DateTime, FixedOffset, Local};
use once_cell::sync::Lazy;
use reqwest::header::{ACCEPT, USER_AGENT};
use reqwest::Client;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DATACENTER_KEYWORDS: &[&str] = &[
    "amazon",
    "amazonaws",
    "aws",
    "google cloud",
    "googleusercontent",
    "gcp",
    "microsoft",
    "azure",
    "digitalocean",
    "vultr",
    "linode",
    "akamai",
    "ovh",
    "hetzner",
    "contabo",
    "choopa",
    "cloudflare",
    "oracle",
    "alibaba",
    "aliyun",
    "tencent",
    "huawei",
    "scaleway",
    "leaseweb",
    "datacamp",
    "m247",
    "packet",
    "equinix",
    "rackspace",
    "hosting",
    "datacenter",
    "vps",
    "colo",
    "cloud",
    "idc",
    "bgp",
    "cdn",
    "server",
    "bage",
    "dmit",
    "bandwagon",
    "zenlayer",
    "xtom",
    "misaka",
    "akari",
    "hytron",
    "psychz",
    "quadranet",
    "sharktech",
    "cogent",
    "hurricane electric",
];

const RESIDENTIAL_ISP_ALLOWLIST: &[&str] = &[
    "comcast",
    "verizon",
    "at&t",
    "charter",
    "spectrum",
    "cox communications",
    "videotron",
    "bell canada",
    "rogers",
    "telstra",
    "bt group",
    "virgin media",
    "sky uk",
    "deutsche telekom",
    "orange s.a",
    "free sas",
    "ntt communications",
    "kddi",
    "softbank",
    "chunghwa",
    "singtel",
    "starhub",
    "korea telecom",
    "sk broadband",
    "lg uplus",
    "vodafone",
];

const RESIDENTIAL_PTR_KEYWORDS: &[&str] = &[
    "comcast.net",
    "hsd1.",
    "verizon",
    "fios",
    "att.net",
    "sbcglobal",
    "charter.com",
    "spectrum",
    "cox.net",
    "t-mobile",
    "bbtec.net",
    "ocn.ne.jp",
    "so-net.ne.jp",
    "au-net.ne.jp",
    "hinet.net",
    "singnet",
    "starhub",
    "btcentralplus",
    "virginm.net",
    "telekom",
    "orange.fr",
    "free.fr",
    "videotron.ca",
    "modemcable",
    "residential",
    "dynamic",
    "cable",
    "fiber",
    "ftth",
    "broadband",
    "home.",
];

const HIGH_SENSITIVITY_SEAT_IDS: &[&str] = &[
    "claude",
    "claude-desktop",
    "chatgpt",
    "chatgpt-desktop",
    "gemini-desktop",
    "agy",
    "antigravity",
    "cursor",
    "codex",
];

const MAX_INTEL_CACHE_ENTRIES: usize = 512;

/// 线路纯净度五维量化原始输入信号
#[derive(Debug, Clone, Default)]
pub struct PurityRawSignals {
    pub exit_ip: String,
    pub asn: Option<String>,
    pub asn_org: Option<String>,
    pub asn_type_raw: Option<String>,
    pub company_type_raw: Option<String>,
    pub country_code: Option<String>,
    pub asn_country_code: Option<String>,
    pub exit_timezone: Option<String>,
    pub ptr_record: Option<String>,
    pub is_datacenter: bool,
    pub is_proxy: bool,
    pub is_vpn: bool,
    pub is_tor: bool,
    pub is_abuser: bool,
    pub abuser_score_ratio: f64,
    pub spamhaus_listed: bool,
    pub spamhaus_code: Option<String>,
    pub ipqs_fraud_score: Option<i32>,
    pub proxy_check_risk: Option<i32>,
    pub proxy_check_type: Option<String>,
    pub peering_db_type: Option<String>,
    pub data_sources: Vec<String>,
    pub allow_insecure: bool,
    pub ai_reachability: Vec<String>,
    pub cloudflare_challenged: bool,
}

static SHARED_INTEL_HTTP: Lazy<Client> = Lazy::new(|| {
    Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(7))
        .default_headers({
            let mut h = reqwest::header::HeaderMap::new();
            h.insert(
                USER_AGENT,
                format!("AgentProxyHub/{}", ProjectMetadata::VERSION)
                    .parse()
                    .unwrap(),
            );
            h
        })
        .build()
        .expect("创建共享纯净度探测 HTTP 客户端失败")
});

static IP_INTEL_CACHE: Lazy<Mutex<HashMap<String, (PurityRawSignals, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static IP_INFLIGHT_LOCKS: Lazy<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static PEERING_DB_CACHE: Lazy<Mutex<HashMap<String, (Option<String>, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub struct NodePurityAnalyzer;

impl NodePurityAnalyzer {
    pub fn is_valid_public_exit_ip(exit_ip: Option<&str>) -> bool {
        let Some(raw) = exit_ip.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        raw.parse::<IpAddr>()
            .is_ok_and(|ip| !is_private_or_loopback(ip))
    }

    /// 归一化计算 AI 实测摘要签名，用于检测 AI 可达性变化并触发维度 4 与总分同步刷新
    pub fn compute_ai_probe_signature(ai_reachability: &[String]) -> String {
        let (ok_cnt, fail_cnt, cf) = summarize_ai_reachability(ai_reachability);
        format!("ok:{ok_cnt},fail:{fail_cnt},cf:{}", if cf { 1 } else { 0 })
    }

    /// 判断节点纯净度报告是否需要刷新（出口 IP 变更、AI 实测态变更、低置信度冷却到期、或超过 24h）
    pub fn needs_refresh(node: &ProxyNode, force: bool) -> bool {
        if node.is_info_entry() || node.protocol == ProxyProtocol::DIRECT_PHYSICAL {
            return false;
        }
        if force {
            return true;
        }
        let Some(ref rep) = node.purity else {
            return true;
        };
        // 若当前已获取有效公网出口 IP，且与报告记录的出口 IP 不一致，立即失效重评
        let cur_ip = node.exit_ip.trim();
        if Self::is_valid_public_exit_ip(Some(cur_ip)) {
            match rep.analyzed_exit_ip.as_deref().map(str::trim) {
                Some(prev) if prev.eq_ignore_ascii_case(cur_ip) => {}
                _ => return true,
            }
        }
        // 若 AI 实测状态（可达数 / 全挂 / CF 盾）已变更，需要同步更新维度 4 与总分
        let cur_sig = Self::compute_ai_probe_signature(&node.ai_reachability);
        if rep.ai_probe_signature.as_deref() != Some(cur_sig.as_str()) {
            return true;
        }
        let elapsed = Local::now().fixed_offset() - rep.checked_at;
        // 低置信度（外部情报临时受限）缩短为 30 分钟后自动允许补测
        if rep.confidence.eq_ignore_ascii_case("low") && elapsed.num_minutes() >= 30 {
            return true;
        }
        elapsed.num_hours() >= 24
    }

    /// 对单个拥有公网 ExitIp 的节点执行多源交叉五维纯净度体检（同出口 IP 自动并发去重）
    pub async fn analyze_node(
        node: &ProxyNode,
        settings: &IsolationSettings,
    ) -> Option<NodePurityReport> {
        if node.is_info_entry() || node.protocol == ProxyProtocol::DIRECT_PHYSICAL {
            return None;
        }
        let ip = node.exit_ip.trim();
        let ip_addr: IpAddr = ip.parse().ok()?;
        if is_private_or_loopback(ip_addr) {
            return None;
        }

        let ip_key = ip.to_lowercase();
        let ip_lock = {
            let mut locks = IP_INFLIGHT_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
            if locks.len() > MAX_INTEL_CACHE_ENTRIES {
                locks.retain(|_, v| Arc::strong_count(v) > 1);
            }
            Arc::clone(
                locks
                    .entry(ip_key.clone())
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            )
        };
        let _ip_guard = ip_lock.lock().await;

        let mut signals = PurityRawSignals {
            exit_ip: ip.to_string(),
            allow_insecure: node.allow_insecure,
            ai_reachability: node.ai_reachability.clone(),
            cloudflare_challenged: detect_cf_challenge(&node.ai_reachability),
            ..PurityRawSignals::default()
        };

        let ipqs_key = settings
            .ipqs_api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let ipapi_key = settings
            .ip_api_is_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if let Ok(cache) = IP_INTEL_CACHE.lock() {
            if let Some((snap, ts)) = cache.get(&ip_key) {
                if ts.elapsed() < Duration::from_secs(1800)
                    && (ipqs_key.is_none() || snap.ipqs_fraud_score.is_some())
                    && (ipapi_key.is_none() || snap.data_sources.iter().any(|s| s == "ipapi.is"))
                {
                    copy_intel_fields(snap, &mut signals);
                    return Some(Self::compute_purity_report(&signals, None));
                }
            }
        }

        let http = &*SHARED_INTEL_HTTP;
        let (pc_json, ptr_res, spamhaus_res, ipapi_json, ipqs_score) = tokio::join!(
            fetch_proxycheck(http, ip),
            lookup_ptr_via_doh(http, ip_addr),
            lookup_spamhaus_zen_via_doh(http, ip_addr),
            async {
                match ipapi_key {
                    Some(k) => fetch_ipapi_is(http, ip, k).await,
                    None => None,
                }
            },
            async {
                match ipqs_key {
                    Some(k) => fetch_ipqs_fraud_score(http, k, ip).await,
                    None => None,
                }
            }
        );

        let mut got_primary = false;
        if let Some(ref json) = pc_json {
            got_primary |= apply_proxycheck_result(&mut signals, ip, json);
        }
        if let Some(ref json) = ipapi_json {
            got_primary |= apply_ipapi_is_result(&mut signals, json);
        }

        // 主源均不可用时仅回退 HTTPS-only ipwho.is
        if !got_primary {
            got_primary |= fetch_ipwhois_fallback(http, ip, &mut signals).await;
        }

        if let (Some(ptr), src) = ptr_res {
            signals.ptr_record = Some(ptr);
            if let Some(s) = src {
                signals.data_sources.push(s);
            }
        }
        if let Some((listed, code)) = spamhaus_res {
            signals.spamhaus_listed = listed;
            signals.spamhaus_code = code;
            signals.data_sources.push("Spamhaus DNSBL".to_string());
        }
        if let Some(fs) = ipqs_score {
            signals.ipqs_fraud_score = Some(fs);
            signals.data_sources.push("IPQS".to_string());
        }

        // 阶段 2：并发补充 PeeringDB 与 RIPEstat RIR 注册国家
        let asn_opt = signals.asn.clone();
        let need_rir = signals.asn_country_code.is_none();
        let (pdb_type, rir_cc) = tokio::join!(
            async {
                match asn_opt.as_deref() {
                    Some(asn) => fetch_peeringdb_type(http, asn).await,
                    None => None,
                }
            },
            async {
                if need_rir {
                    fetch_ripe_rir_country(http, ip).await
                } else {
                    None
                }
            }
        );

        if let Some(pdb) = pdb_type {
            signals.peering_db_type = Some(pdb);
            signals.data_sources.push("PeeringDB".to_string());
        }
        if let Some(cc) = rir_cc {
            signals.asn_country_code = Some(cc);
            signals.data_sources.push("RIPEstat".to_string());
        }

        // 仅在命中主情报源或至少 2 个独立源时写入缓存，避免限流/瞬断的残缺结果被长时间缓存
        if got_primary || signals.data_sources.len() >= 2 {
            if let Ok(mut cache) = IP_INTEL_CACHE.lock() {
                prune_cache(&mut cache, Duration::from_secs(1800));
                let mut snap = PurityRawSignals {
                    exit_ip: ip.to_string(),
                    ..PurityRawSignals::default()
                };
                copy_intel_fields(&signals, &mut snap);
                cache.insert(ip_key, (snap, Instant::now()));
            }
            if let Ok(mut pdb_cache) = PEERING_DB_CACHE.lock() {
                prune_cache(&mut pdb_cache, Duration::from_secs(86400));
            }
        }

        Some(Self::compute_purity_report(&signals, None))
    }

    /// 纯函数五维纯净度计算引擎（0-100 分，越高越纯净）
    pub fn compute_purity_report(
        s: &PurityRawSignals,
        now_override: Option<DateTime<FixedOffset>>,
    ) -> NodePurityReport {
        let mut risk_flags: Vec<String> = Vec::new();
        let mut recs: Vec<String> = Vec::new();
        let mut dims: Vec<NodePurityDimension> = Vec::with_capacity(5);

        // 维度 1：ASN 资产层级（35 分）
        let asn_type_norm = s.asn_type_raw.as_deref().unwrap_or("").trim().to_lowercase();
        let comp_type_norm = s
            .company_type_raw
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let pc_type_norm = s
            .proxy_check_type
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let pdb_type_norm = s
            .peering_db_type
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let org_lower = s.asn_org.as_deref().unwrap_or("").to_lowercase();
        let ptr_lower = s.ptr_record.as_deref().unwrap_or("").trim().to_lowercase();

        let org_is_res_isp = RESIDENTIAL_ISP_ALLOWLIST
            .iter()
            .any(|k| org_lower.contains(k));
        let org_looks_dc = !org_is_res_isp
            && DATACENTER_KEYWORDS.iter().any(|k| org_lower.contains(k));
        let ptr_looks_res = !ptr_lower.is_empty()
            && RESIDENTIAL_PTR_KEYWORDS
                .iter()
                .any(|k| ptr_lower.contains(k));
        let pc_is_hosting_or_vpn = matches!(
            pc_type_norm.as_str(),
            "hosting" | "vpn" | "compromised server" | "socks" | "http" | "shadowsocks"
        );

        let asn_label = s
            .asn_org
            .as_deref()
            .or(s.asn.as_deref())
            .unwrap_or("Unknown");

        let (resolved_asn_type, is_dual_isp, dim1_score, dim1_detail, dim1_tone) = if s.is_datacenter
            || asn_type_norm == "hosting"
            || pc_is_hosting_or_vpn
            || org_looks_dc
        {
            let tag = if pc_type_norm == "vpn" {
                "VPN/机房"
            } else {
                "数据中心/机房"
            };
            risk_flags.push(
                if pc_type_norm == "vpn" {
                    "VPN/代理机房段"
                } else {
                    "数据中心机房 IP"
                }
                .to_string(),
            );
            recs.push(
                "该节点属于机房或 VPN/云托管 ASN，主力 ChatGPT / Claude 建议优先改绑原生住宅 ISP 节点，或仅作备用容灾。"
                    .to_string(),
            );
            (
                "hosting",
                false,
                6,
                format!("{tag} ASN ({asn_label})"),
                "critical",
            )
        } else if !s.is_proxy
            && !s.is_vpn
            && !s.is_tor
            && (asn_type_norm == "isp"
                || matches!(pc_type_norm.as_str(), "residential" | "wireless")
                || (pdb_type_norm.contains("cable/dsl/isp") && ptr_looks_res))
        {
            let dual = asn_type_norm == "isp" && comp_type_norm == "isp";
            let detail = if dual {
                format!("原生双 ISP 住宅 ({asn_label})")
            } else {
                format!("ISP 住宅宽带 ({asn_label})")
            };
            (
                if dual { "dual_isp" } else { "isp" },
                dual,
                if dual { 35 } else { 30 },
                detail,
                "ok",
            )
        } else if matches!(asn_type_norm.as_str(), "education" | "government")
            || pc_type_norm == "education"
            || pdb_type_norm.contains("educational")
        {
            (
                "education",
                false,
                28,
                format!("教育/机构网 ({asn_label})"),
                "ok",
            )
        } else if asn_type_norm == "business"
            || comp_type_norm == "business"
            || pc_type_norm == "business"
            || matches!(pdb_type_norm.as_str(), "nsp" | "content" | "enterprise")
        {
            let sub_tag = match pdb_type_norm.as_str() {
                "nsp" => "骨干网/商宽",
                "content" => "内容/CDN 网",
                _ => "商业宽带",
            };
            risk_flags.push("商业/骨干网属性".to_string());
            (
                "business",
                false,
                18,
                format!("{sub_tag} ASN ({asn_label})"),
                "warn",
            )
        } else {
            let detail = match s.asn_org.as_deref().filter(|x| !x.trim().is_empty()) {
                Some(org) => format!("未分类 ASN ({org})"),
                None => "ASN 类型未确认（情报不足）".to_string(),
            };
            ("unknown", false, 14, detail, "warn")
        };

        dims.push(NodePurityDimension {
            key: "asn".to_string(),
            label: "ASN 资产层级".to_string(),
            score: dim1_score,
            max_score: 35,
            detail: dim1_detail,
            tone: dim1_tone.to_string(),
        });

        // 维度 2：信誉与欺诈风险（25 分）
        let mut free_penalty = 0i32;
        if s.is_tor {
            free_penalty += 25;
            risk_flags.push("Tor 出口节点".to_string());
        }
        if s.is_abuser {
            free_penalty += 12;
            risk_flags.push("历史滥用标记".to_string());
        }
        if s.spamhaus_listed {
            free_penalty += 12;
            let tag = s
                .spamhaus_code
                .as_deref()
                .map(|c| format!("Spamhaus 黑名单 ({c})"))
                .unwrap_or_else(|| "Spamhaus 黑名单".to_string());
            risk_flags.push(tag);
        }
        if s.is_proxy || s.is_vpn {
            free_penalty += 10;
            risk_flags.push("公开代理/VPN 标记".to_string());
        }
        if s.is_datacenter {
            free_penalty += 5;
        }
        if s.abuser_score_ratio > 0.01 {
            free_penalty += ((s.abuser_score_ratio * 40.0).round() as i32).min(8);
        }
        if let Some(pcr) = s.proxy_check_risk {
            if pcr >= 66 {
                free_penalty += 10;
                risk_flags.push(format!("高代理风险分 ({pcr})"));
            } else if pcr >= 33 {
                free_penalty += 5;
            }
        }

        let mut dim2_score = (25 - free_penalty).max(0);
        let mut multi_source_amplified = false;
        let dim2_detail = if let Some(raw_fs) = s.ipqs_fraud_score {
            let fs = raw_fs.clamp(0, 100);
            let ipqs_score = ((100 - fs) as f64 * 0.25).round() as i32;
            if free_penalty >= 10 && fs >= 60 {
                multi_source_amplified = true;
                dim2_score = (dim2_score.min(ipqs_score) - 6).max(0);
                risk_flags.push(format!("多源一致高危 (IPQS {fs})"));
                recs.push(format!(
                    "多源信誉与 IPQS (FraudScore {fs}) 均判定高危，属硬污染 IP 段，更换客户端指纹无法挽救，建议立即更换出口。"
                ));
            } else {
                dim2_score = dim2_score.min(ipqs_score);
                if fs >= 60 {
                    risk_flags.push(format!("IPQS 欺诈分 {fs}"));
                }
            }
            format!(
                "IPQS FraudScore {fs} · {}",
                if s.is_proxy || s.is_vpn {
                    "命中代理标记"
                } else {
                    "无公开代理记录"
                }
            )
        } else if s.proxy_check_risk.is_some_and(|r| r >= 66)
            && (s.is_proxy || s.is_vpn || s.is_datacenter)
        {
            multi_source_amplified = true;
            dim2_score = (dim2_score - 4).max(0);
            format!(
                "proxycheck 风险分 {} · 命中代理/机房标记",
                s.proxy_check_risk.unwrap()
            )
        } else if free_penalty == 0 {
            match s.proxy_check_risk {
                Some(r) => format!("proxycheck 风险分 {r} · 无黑名单记录"),
                None => "无代理/滥用/Tor 黑名单记录".to_string(),
            }
        } else {
            risk_flags
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join(" · ")
        };

        dims.push(NodePurityDimension {
            key: "reputation".to_string(),
            label: "信誉与欺诈风险".to_string(),
            score: dim2_score,
            max_score: 25,
            detail: dim2_detail,
            tone: if dim2_score >= 18 {
                "ok"
            } else if dim2_score >= 10 {
                "warn"
            } else {
                "critical"
            }
            .to_string(),
        });

        // 维度 3：反向 DNS / PTR 特征（15 分）
        let (ptr_cat, dim3_score, dim3_detail) =
            if !ptr_lower.is_empty() && DATACENTER_KEYWORDS.iter().any(|k| ptr_lower.contains(k)) {
                risk_flags.push("云厂商 PTR 特征".to_string());
                (
                    "datacenter",
                    2,
                    format!("云托管 PTR ({})", s.ptr_record.as_deref().unwrap_or("")),
                )
            } else if ptr_looks_res {
                (
                    "residential",
                    15,
                    format!("家宽客户 PTR ({})", s.ptr_record.as_deref().unwrap_or("")),
                )
            } else {
                let d = match s.ptr_record.as_deref().filter(|x| !x.is_empty()) {
                    Some(p) => format!("中性 PTR ({p})"),
                    None => "无反向 PTR 记录（中性）".to_string(),
                };
                ("neutral", 9, d)
            };

        dims.push(NodePurityDimension {
            key: "ptr".to_string(),
            label: "反向 DNS (PTR)".to_string(),
            score: dim3_score,
            max_score: 15,
            detail: dim3_detail,
            tone: if dim3_score >= 12 {
                "ok"
            } else if dim3_score >= 8 {
                "warn"
            } else {
                "critical"
            }
            .to_string(),
        });

        // 维度 4：AI 平台实测与 Cloudflare 盾牌（15 分）
        let (reachable_count, failed_ai_count, cf_from_tags) =
            summarize_ai_reachability(&s.ai_reachability);
        let cf_blocked = s.cloudflare_challenged || cf_from_tags;
        let (dim4_score, dim4_detail) = if cf_blocked {
            risk_flags.push("命中 CF 拦截盾".to_string());
            recs.push("出口已触发 Cloudflare 拦截或地区封禁，建议更换纯净住宅落地。".to_string());
            (0, "命中 Cloudflare 403 / 1020 拦截盾".to_string())
        } else if reachable_count >= 3 {
            (15, "Claude / ChatGPT / Antigravity 全部直通无盾".to_string())
        } else if reachable_count == 2 {
            (11, "部分 AI 平台可达 (2/3)".to_string())
        } else if reachable_count == 1 {
            (7, "部分 AI 平台可达 (1/3)".to_string())
        } else if failed_ai_count > 0 {
            risk_flags.push("AI 平台实测均不可达".to_string());
            recs.push("该出口虽然能获取公网 IP，但 Claude / ChatGPT / Antigravity 端点均未通，不建议用于主力 AI 席位。".to_string());
            (1, format!("AI 平台实测不可达 (0/{failed_ai_count})"))
        } else {
            (6, "尚未完成三大 AI 平台实测".to_string())
        };

        dims.push(NodePurityDimension {
            key: "ai_probe".to_string(),
            label: "AI 实测与 CF 盾牌".to_string(),
            score: dim4_score,
            max_score: 15,
            detail: dim4_detail,
            tone: if dim4_score >= 12 {
                "ok"
            } else if dim4_score >= 6 {
                "warn"
            } else {
                "critical"
            }
            .to_string(),
        });

        // 维度 5：地理一致性与协议安全（10 分）
        let is_broadcast = match (s.country_code.as_deref(), s.asn_country_code.as_deref()) {
            (Some(c1), Some(c2)) if !c1.is_empty() && !c2.is_empty() => {
                !c1.eq_ignore_ascii_case(c2)
            }
            _ => false,
        };
        let mut dim5_score = 10i32;
        let mut dim5_notes = Vec::new();
        if is_broadcast {
            dim5_score -= 4;
            let c_asn = s.asn_country_code.as_deref().unwrap_or("");
            let c_geo = s.country_code.as_deref().unwrap_or("");
            risk_flags.push(format!("广播 IP ({c_asn}→{c_geo})"));
            dim5_notes.push(format!("广播漂移 {c_asn}→{c_geo}"));
            recs.push("该出口为跨国广播 IP，部分风控引擎可能判定地理不一致，建议在席位开启「出口国家硬门禁」并留意登录验证。".to_string());
        }
        if s.allow_insecure {
            dim5_score -= 6;
            risk_flags.push("跳过 TLS 校验".to_string());
            dim5_notes.push("跳过 TLS 证书校验".to_string());
            recs.push(
                "节点已启用 allowInsecure，存在中间人劫持风险，不建议承载高价值 AI 账号。"
                    .to_string(),
            );
        }
        dim5_score = dim5_score.max(0);

        dims.push(NodePurityDimension {
            key: "consistency".to_string(),
            label: "地理与协议安全".to_string(),
            score: dim5_score,
            max_score: 10,
            detail: if dim5_notes.is_empty() {
                "原生归属一致 · TLS 校验严格".to_string()
            } else {
                dim5_notes.join(" · ")
            },
            tone: if dim5_score >= 8 {
                "ok"
            } else if dim5_score >= 5 {
                "warn"
            } else {
                "critical"
            }
            .to_string(),
        });

        let mut total = (dim1_score + dim2_score + dim3_score + dim4_score + dim5_score).clamp(0, 100);
        let distinct_sources = dedup_preserve_order(&s.data_sources);
        let has_primary_classifier = s.proxy_check_type.as_deref().is_some_and(|x| !x.is_empty())
            || s.asn_type_raw.as_deref().is_some_and(|x| !x.is_empty())
            || s.ipqs_fraud_score.is_some()
            || s.is_datacenter
            || s.is_proxy
            || s.is_vpn
            || s.is_tor;

        let confidence = if has_primary_classifier && resolved_asn_type != "unknown" {
            if distinct_sources.len() >= 2 || s.ipqs_fraud_score.is_some() || is_dual_isp {
                "high"
            } else {
                "medium"
            }
        } else if resolved_asn_type != "unknown" || s.asn.as_deref().is_some_and(|x| !x.is_empty()) {
            "medium"
        } else {
            "low"
        };

        if confidence == "low" {
            total = total.min(58);
            risk_flags.push("情报源受限，置信度偏低".to_string());
            recs.push("本次体检未能从主情报源获取完整 ASN 分类，分数已做保守封顶；建议稍后重试或配置可选 ipapi.is / IPQS Key。".to_string());
        }

        if s.is_tor || cf_blocked {
            total = total.min(38);
        }

        let (grade, grade_label, tone) = if total >= 85 {
            ("S", "原生纯净", "ok")
        } else if total >= 65 {
            ("A", "良好可用", "indigo")
        } else if total >= 40 {
            ("B", if confidence == "low" { "情报不足" } else { "机房中危" }, "warn")
        } else {
            ("C", "高危污染", "critical")
        };

        if recs.is_empty() && total >= 85 {
            recs.push("出口纯净度极佳，适合绑定主力 ChatGPT / Claude / Antigravity 席位并保持一席一 IP 隔离。".to_string());
        }

        NodePurityReport {
            score: total,
            grade: grade.to_string(),
            grade_label: grade_label.to_string(),
            tone: tone.to_string(),
            asn: s.asn.clone(),
            asn_org: s.asn_org.clone(),
            asn_type: resolved_asn_type.to_string(),
            is_dual_isp,
            ptr_record: s.ptr_record.clone(),
            ptr_category: ptr_cat.to_string(),
            country_code: s.country_code.clone(),
            asn_country_code: s.asn_country_code.clone(),
            is_broadcast_ip: is_broadcast,
            exit_timezone: s.exit_timezone.clone(),
            is_proxy_or_vpn: s.is_proxy || s.is_vpn,
            is_tor: s.is_tor,
            is_abuser: s.is_abuser,
            ipqs_fraud_score: s.ipqs_fraud_score,
            proxy_check_risk: s.proxy_check_risk,
            peering_db_type: s.peering_db_type.clone(),
            confidence: confidence.to_string(),
            data_sources: distinct_sources,
            multi_source_amplified,
            cloudflare_challenged: cf_blocked,
            risk_flags: dedup_preserve_order(&risk_flags),
            recommendations: dedup_preserve_order(&recs),
            analyzed_exit_ip: (!s.exit_ip.trim().is_empty()).then(|| s.exit_ip.trim().to_string()),
            ai_probe_signature: Some(Self::compute_ai_probe_signature(&s.ai_reachability)),
            dimensions: dims,
            checked_at: now_override.unwrap_or_else(|| Local::now().fixed_offset()),
        }
    }

    /// 评估所有席位（含多开实例）综合风控告警
    pub fn evaluate_seat_risks(
        seats: &[AppSeat],
        instances: &[ManagedAppInstance],
        nodes: &[ProxyNode],
        local_utc_offset_hours_override: Option<f64>,
    ) -> Vec<SeatRiskAlertDto> {
        let mut node_by_id: HashMap<String, &ProxyNode> = HashMap::new();
        for n in nodes {
            node_by_id.entry(n.id.to_lowercase()).or_insert(n);
        }

        let mut all_seats: Vec<AppSeat> = seats.to_vec();
        for inst in instances {
            if let Some(base) = seats
                .iter()
                .find(|s| s.id.eq_ignore_ascii_case(&inst.base_seat_id))
            {
                all_seats.push(inst.to_virtual_seat(base));
            }
        }

        let mut exit_ip_to_seats: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for seat in all_seats.iter().filter(|s| s.enabled) {
            let Some(bid) = seat.bound_node_id.as_deref().filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let Some(bn) = node_by_id.get(&bid.to_lowercase()) else {
                continue;
            };
            if bn.protocol == ProxyProtocol::DIRECT_PHYSICAL {
                continue;
            }
            let ip = bn.exit_ip.trim();
            if !Self::is_valid_public_exit_ip(Some(ip)) {
                continue;
            }
            exit_ip_to_seats
                .entry(ip.to_lowercase())
                .or_default()
                .push((seat.id.clone(), seat.name.clone()));
        }

        let best_clean_node = nodes
            .iter()
            .filter(|n| {
                !n.is_info_entry()
                    && n.protocol != ProxyProtocol::DIRECT_PHYSICAL
                    && n.status == "online"
                    && (!n.allow_insecure || n.insecure_approved)
                    && n.purity.as_ref().is_some_and(|p| p.score >= 65)
            })
            .min_by(|a, b| {
                let sa = a.purity.as_ref().map(|p| p.score).unwrap_or(0);
                let sb = b.purity.as_ref().map(|p| p.score).unwrap_or(0);
                sb.cmp(&sa)
                    .then_with(|| a.latency_ms.unwrap_or(i32::MAX).cmp(&b.latency_ms.unwrap_or(i32::MAX)))
            });

        let local_offset_hours = local_utc_offset_hours_override
            .unwrap_or_else(|| Local::now().offset().local_minus_utc() as f64 / 3600.0);

        let mut alerts = Vec::new();
        for seat in &all_seats {
            let Some(bid) = seat.bound_node_id.as_deref().filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let Some(bound) = node_by_id.get(&bid.to_lowercase()) else {
                continue;
            };
            if bound.protocol == ProxyProtocol::DIRECT_PHYSICAL {
                continue;
            }

            let mut reasons = Vec::new();
            let mut level = "ok";
            let mut tz_hint = None;
            let mut shared_seats = Vec::new();

            let base_id = seat.id.split(":inst:").next().unwrap_or(&seat.id);
            let is_high_sens = HIGH_SENSITIVITY_SEAT_IDS
                .iter()
                .any(|id| id.eq_ignore_ascii_case(base_id));

            if let Some(ref purity) = bound.purity {
                if purity.score < 40 || purity.cloudflare_challenged || purity.is_tor {
                    level = "critical";
                    reasons.push(format!(
                        "当前出口纯净度仅 {} 分 ({} 级 · {})，易触发 1020 或账号风控",
                        purity.score, purity.grade, purity.grade_label
                    ));
                } else if is_high_sens && purity.score < 65 && purity.asn_type == "hosting" {
                    if level == "ok" {
                        level = "warn";
                    }
                    reasons.push(format!(
                        "主力 AI 席位当前绑定了机房节点 ({} 分)，建议优先使用原生住宅 ISP 节点",
                        purity.score
                    ));
                }

                if let Some(ref tz) = purity.exit_timezone {
                    tz_hint = compute_timezone_mismatch_hint(local_offset_hours, tz);
                }
            }

            if let Some(loss) = bound.loss_rate_pct {
                if loss >= 20.0 {
                    if level == "ok" {
                        level = "warn";
                    }
                    reasons.push(format!(
                        "近期验真丢包/超时率达 {loss:.0}%，晚高峰易断流触发风控重试，建议准备备用线路"
                    ));
                }
            }
            if let Some(jitter) = bound.jitter_ms {
                if jitter >= 150 {
                    if level == "ok" {
                        level = "warn";
                    }
                    reasons.push(format!(
                        "当前链路延迟抖动偏高 (±{jitter}ms)，长对话流式传输易中断"
                    ));
                }
            }

            if seat.enabled {
                let ip_key = bound.exit_ip.trim().to_lowercase();
                if let Some(co_seats) = exit_ip_to_seats.get(&ip_key) {
                    if co_seats.len() > 1 {
                        let others: Vec<String> = co_seats
                            .iter()
                            .filter(|(sid, _)| !sid.eq_ignore_ascii_case(&seat.id))
                            .map(|(_, sname)| sname.clone())
                            .collect();
                        shared_seats = dedup_preserve_order(&others);
                        if !shared_seats.is_empty() {
                            if level == "ok" {
                                level = "warn";
                            }
                            reasons.push(format!(
                                "与 {} 共用同一出口 IP ({})，多号并发易增加关联风控",
                                shared_seats.join("、"),
                                bound.exit_ip
                            ));
                        }
                    }
                }
            }

            if reasons.is_empty() && tz_hint.is_none() {
                continue;
            }

            let offer_switch = best_clean_node.is_some_and(|best| {
                !best.id.eq_ignore_ascii_case(&bound.id)
                    && bound.purity.as_ref().is_none_or(|p| {
                        best.purity.as_ref().map(|bp| bp.score).unwrap_or(0) > p.score + 10
                    })
            });

            let summary = reasons
                .first()
                .cloned()
                .or_else(|| tz_hint.clone())
                .unwrap_or_default();

            alerts.push(SeatRiskAlertDto {
                seat_id: seat.id.clone(),
                level: level.to_string(),
                summary,
                reasons,
                shared_exit_ip_seats: shared_seats,
                timezone_mismatch_hint: tz_hint,
                recommended_node_id: offer_switch.then(|| best_clean_node.unwrap().id.clone()),
                recommended_node_name: offer_switch.then(|| best_clean_node.unwrap().name.clone()),
                recommended_node_score: if offer_switch {
                    best_clean_node.unwrap().purity.as_ref().map(|p| p.score)
                } else {
                    None
                },
            });
        }

        alerts
    }
}

/// 常用 IANA 时区标准 UTC 偏移（小时）对比，偏差 >= 3h 时输出预警提示
pub fn compute_timezone_mismatch_hint(
    local_utc_offset_hours: f64,
    exit_iana_tz: &str,
) -> Option<String> {
    let exit_off = iana_standard_offset_hours(exit_iana_tz)?;
    let diff = (local_utc_offset_hours - exit_off).abs();
    if diff >= 3.0 {
        let sign = if exit_off >= 0.0 { "+" } else { "-" };
        let abs_h = exit_off.abs();
        let diff_str = if (diff - diff.round()).abs() < 0.05 {
            format!("{:.0}", diff)
        } else {
            format!("{:.1}", diff)
        };
        return Some(format!(
            "本机时区与出口 {exit_iana_tz} (UTC{sign}{:.0}) 相差 {diff_str}h",
            abs_h
        ));
    }
    None
}

fn iana_standard_offset_hours(tz: &str) -> Option<f64> {
    match tz.trim() {
        "UTC" | "Etc/UTC" | "Europe/London" | "Europe/Dublin" | "Europe/Lisbon" => Some(0.0),
        "Europe/Paris" | "Europe/Berlin" | "Europe/Amsterdam" | "Europe/Frankfurt"
        | "Europe/Madrid" | "Europe/Rome" | "Europe/Zurich" | "Europe/Stockholm"
        | "Europe/Warsaw" | "Europe/Vienna" => Some(1.0),
        "Europe/Athens" | "Europe/Helsinki" | "Europe/Bucharest" | "Europe/Kyiv" => Some(2.0),
        "Europe/Moscow" | "Europe/Istanbul" | "Asia/Riyadh" => Some(3.0),
        "Asia/Dubai" => Some(4.0),
        "Asia/Kolkata" | "Asia/Calcutta" => Some(5.5),
        "Asia/Bangkok" | "Asia/Ho_Chi_Minh" | "Asia/Jakarta" => Some(7.0),
        "Asia/Shanghai" | "Asia/Hong_Kong" | "Asia/Taipei" | "Asia/Singapore"
        | "Asia/Kuala_Lumpur" | "Asia/Manila" | "Australia/Perth" => Some(8.0),
        "Asia/Tokyo" | "Asia/Seoul" => Some(9.0),
        "Australia/Sydney" | "Australia/Melbourne" | "Australia/Brisbane" => Some(10.0),
        "Pacific/Auckland" => Some(12.0),
        "America/Los_Angeles" | "America/Vancouver" | "America/Tijuana" => Some(-8.0),
        "America/Denver" | "America/Phoenix" => Some(-7.0),
        "America/Chicago" | "America/Mexico_City" | "America/Dallas" => Some(-6.0),
        "America/New_York" | "America/Toronto" | "America/Montreal" | "America/Detroit" => {
            Some(-5.0)
        }
        "America/Sao_Paulo" | "America/Argentina/Buenos_Aires" => Some(-3.0),
        _ => None,
    }
}

pub fn is_private_or_loopback(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        other => other,
    };
    if ip.is_loopback() || ip.is_unspecified() {
        return true;
    }
    match ip {
        IpAddr::V4(v4) => {
            let b = v4.octets();
            b[0] == 0
                || b[0] == 10
                || (b[0] == 100 && (64..=127).contains(&b[1])) // CGNAT 100.64.0.0/10
                || (b[0] == 172 && (16..=31).contains(&b[1]))
                || (b[0] == 192 && b[1] == 168)
                || (b[0] == 198 && (b[1] == 18 || b[1] == 19))
                || (b[0] == 169 && b[1] == 254)
        }
        IpAddr::V6(v6) => {
            let b = v6.octets();
            let is_ula = (b[0] & 0xFE) == 0xFC; // fc00::/7
            let is_link_local = b[0] == 0xFE && (b[1] & 0xC0) == 0x80;
            let is_site_local = b[0] == 0xFE && (b[1] & 0xC0) == 0xC0;
            is_ula || is_link_local || is_site_local
        }
    }
}

fn detect_cf_challenge(reachability: &[String]) -> bool {
    reachability.iter().any(|r| {
        let l = r.to_lowercase();
        l.contains("1020") || r.contains("CF盾") || l.contains("challenge")
    })
}

fn summarize_ai_reachability(reachability: &[String]) -> (usize, usize, bool) {
    let mut ok = 0usize;
    let mut fail = 0usize;
    let mut cf = false;
    for raw in reachability {
        let lower = raw.to_lowercase();
        if lower.contains("1020") || raw.contains("CF盾") || lower.contains("challenge") {
            cf = true;
            fail += 1;
            continue;
        }
        if lower.contains("ms") && !raw.contains('×') && !raw.contains('✕') {
            ok += 1;
        } else if raw.contains('×') || raw.contains('✕') || lower.contains("http 4") || lower.contains("http 5") {
            fail += 1;
        }
    }
    (ok, fail, cf)
}

fn dedup_preserve_order(items: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item.clone());
        }
    }
    out
}

fn copy_intel_fields(src: &PurityRawSignals, dst: &mut PurityRawSignals) {
    dst.asn = src.asn.clone();
    dst.asn_org = src.asn_org.clone();
    dst.asn_type_raw = src.asn_type_raw.clone();
    dst.company_type_raw = src.company_type_raw.clone();
    dst.country_code = src.country_code.clone();
    dst.asn_country_code = src.asn_country_code.clone();
    dst.exit_timezone = src.exit_timezone.clone();
    dst.ptr_record = src.ptr_record.clone();
    dst.is_datacenter = src.is_datacenter;
    dst.is_proxy = src.is_proxy;
    dst.is_vpn = src.is_vpn;
    dst.is_tor = src.is_tor;
    dst.is_abuser = src.is_abuser;
    dst.abuser_score_ratio = src.abuser_score_ratio;
    dst.spamhaus_listed = src.spamhaus_listed;
    dst.spamhaus_code = src.spamhaus_code.clone();
    dst.ipqs_fraud_score = src.ipqs_fraud_score;
    dst.proxy_check_risk = src.proxy_check_risk;
    dst.proxy_check_type = src.proxy_check_type.clone();
    dst.peering_db_type = src.peering_db_type.clone();
    dst.data_sources = dedup_preserve_order(&src.data_sources);
}

fn prune_cache<T>(cache: &mut HashMap<String, (T, Instant)>, max_age: Duration) {
    if cache.len() < MAX_INTEL_CACHE_ENTRIES {
        return;
    }
    cache.retain(|_, (_, ts)| ts.elapsed() < max_age);
    if cache.len() >= MAX_INTEL_CACHE_ENTRIES {
        let mut entries: Vec<(String, Instant)> =
            cache.iter().map(|(k, (_, ts))| (k.clone(), *ts)).collect();
        entries.sort_by_key(|(_, ts)| *ts);
        let to_drop = cache.len().saturating_sub(MAX_INTEL_CACHE_ENTRIES) + 64;
        for (k, _) in entries.into_iter().take(to_drop) {
            cache.remove(&k);
        }
    }
}

fn get_str(obj: &Value, prop: &str) -> Option<String> {
    obj.get(prop)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn get_bool(obj: &Value, prop: &str) -> bool {
    obj.get(prop).and_then(|v| v.as_bool()).unwrap_or(false)
}

async fn fetch_proxycheck(http: &Client, ip: &str) -> Option<String> {
    let url = format!("https://proxycheck.io/v2/{ip}?vpn=1&asn=1&risk=1");
    let resp = http.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().await.ok()?;
    body.trim_start().starts_with('{').then_some(body)
}

fn apply_proxycheck_result(s: &mut PurityRawSignals, ip: &str, json: &str) -> bool {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return false;
    };
    let status = get_str(&root, "status").unwrap_or_default().to_lowercase();
    if status != "ok" && status != "warning" {
        return false;
    }
    let Some(item) = root.get(ip).filter(|v| v.is_object()) else {
        return false;
    };
    if let Some(v) = get_str(item, "asn") {
        s.asn = Some(v);
    }
    if let Some(v) = get_str(item, "organisation").or_else(|| get_str(item, "provider")) {
        s.asn_org = Some(v);
    }
    if let Some(v) = get_str(item, "isocode") {
        s.country_code = Some(v.to_uppercase());
    }
    if let Some(v) = get_str(item, "timezone") {
        s.exit_timezone = Some(v);
    }
    s.proxy_check_type = get_str(item, "type");
    if get_str(item, "proxy").is_some_and(|v| v.eq_ignore_ascii_case("yes")) {
        s.is_proxy = true;
    }
    if let Some(r) = item.get("risk").and_then(|v| v.as_i64()) {
        s.proxy_check_risk = Some((r as i32).clamp(0, 100));
    }
    match s
        .proxy_check_type
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_lowercase()
        .as_str()
    {
        "vpn" | "socks" | "http" | "shadowsocks" => s.is_vpn = true,
        "tor" => s.is_tor = true,
        "hosting" | "compromised server" => s.is_datacenter = true,
        _ => {}
    }
    s.data_sources.push("proxycheck.io".to_string());
    true
}

async fn fetch_ipapi_is(http: &Client, ip: &str, api_key: &str) -> Option<String> {
    let url = format!("https://api.ipapi.is/?q={ip}&key={api_key}");
    let resp = http.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().await.ok()?;
    body.trim_start().starts_with('{').then_some(body)
}

fn apply_ipapi_is_result(s: &mut PurityRawSignals, json: &str) -> bool {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return false;
    };
    let mut has_full = false;
    for (k, target) in [
        ("is_datacenter", &mut s.is_datacenter),
        ("is_proxy", &mut s.is_proxy),
        ("is_vpn", &mut s.is_vpn),
        ("is_tor", &mut s.is_tor),
        ("is_abuser", &mut s.is_abuser),
    ] {
        if root.get(k).is_some() {
            *target = *target || get_bool(&root, k);
            has_full = true;
        }
    }

    if let Some(asn) = root.get("asn") {
        if asn.is_object() {
            has_full = true;
            if let Some(num) = asn.get("asn") {
                if let Some(n) = num.as_i64() {
                    s.asn = Some(format!("AS{n}"));
                } else if let Some(st) = num.as_str() {
                    s.asn = Some(st.to_string());
                }
            }
            if let Some(v) = get_str(asn, "org").or_else(|| get_str(asn, "descr")) {
                s.asn_org = Some(v);
            }
            if let Some(v) = get_str(asn, "type") {
                s.asn_type_raw = Some(v);
            }
            if let Some(v) = get_str(asn, "country") {
                s.asn_country_code = Some(v.to_uppercase());
            }
            if let Some(ab) = get_str(asn, "abuser_score") {
                if let Some(first) = ab.split_whitespace().next() {
                    if let Ok(r) = first.parse::<f64>() {
                        s.abuser_score_ratio = s.abuser_score_ratio.max(r.clamp(0.0, 1.0));
                    }
                }
            }
        }
    }

    if let Some(comp) = root.get("company") {
        if comp.is_object() {
            has_full = true;
            if let Some(v) = get_str(comp, "type") {
                s.company_type_raw = Some(v);
            }
            if s.asn_org.is_none() {
                s.asn_org = get_str(comp, "name");
            }
        }
    }

    if let Some(loc) = root.get("location").filter(|v| v.is_object()) {
        if let Some(v) = get_str(loc, "country_code") {
            s.country_code = Some(v.to_uppercase());
        }
        if let Some(v) = get_str(loc, "timezone") {
            s.exit_timezone = Some(v);
        }
    } else if s.exit_timezone.is_none() {
        s.exit_timezone = get_str(&root, "timezone");
    }

    if has_full {
        s.data_sources.push("ipapi.is".to_string());
    }
    has_full
}

async fn fetch_ipwhois_fallback(http: &Client, ip: &str, s: &mut PurityRawSignals) -> bool {
    let url = format!("https://ipwho.is/{ip}");
    let Ok(resp) = http.get(url).send().await else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    let Ok(root) = resp.json::<Value>().await else {
        return false;
    };
    if root.get("success").and_then(|v| v.as_bool()) == Some(false) {
        return false;
    }
    if s.country_code.is_none() {
        s.country_code = get_str(&root, "country_code").map(|c| c.to_uppercase());
    }
    if s.exit_timezone.is_none() {
        s.exit_timezone = root.get("timezone").and_then(|tz| get_str(tz, "id"));
    }
    if let Some(conn) = root.get("connection").filter(|v| v.is_object()) {
        if s.asn.is_none() {
            if let Some(n) = conn.get("asn").and_then(|v| v.as_i64()) {
                s.asn = Some(format!("AS{n}"));
            }
        }
        if s.asn_org.is_none() {
            s.asn_org = get_str(conn, "org").or_else(|| get_str(conn, "isp"));
        }
    }
    if s.asn.is_some() || s.country_code.is_some() {
        s.data_sources.push("ipwho.is".to_string());
        return true;
    }
    false
}

async fn fetch_peeringdb_type(http: &Client, asn_raw: &str) -> Option<String> {
    let num: i64 = asn_raw
        .trim()
        .trim_start_matches(['A', 'S', 'a', 's'])
        .parse()
        .ok()?;
    if num <= 0 {
        return None;
    }
    let key = num.to_string();
    if let Ok(cache) = PEERING_DB_CACHE.lock() {
        if let Some((val, ts)) = cache.get(&key) {
            if ts.elapsed() < Duration::from_secs(86400) {
                return val.clone();
            }
        }
    }
    let resp = tokio::time::timeout(
        Duration::from_secs(4),
        http.get(format!("https://www.peeringdb.com/api/net?asn={key}"))
            .send(),
    )
    .await
    .ok()?
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let root: Value = resp.json().await.ok()?;
    let info_type = root
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|arr| arr.first())
        .and_then(|first| get_str(first, "info_type"));
    if let Ok(mut cache) = PEERING_DB_CACHE.lock() {
        cache.insert(key, (info_type.clone(), Instant::now()));
    }
    info_type
}

async fn fetch_ripe_rir_country(http: &Client, ip: &str) -> Option<String> {
    let resp = tokio::time::timeout(
        Duration::from_millis(3500),
        http.get(format!(
            "https://stat.ripe.net/data/rir/data.json?resource={ip}"
        ))
        .send(),
    )
    .await
    .ok()?
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let root: Value = resp.json().await.ok()?;
    let cc = root
        .get("data")
        .and_then(|d| d.get("rirs"))
        .and_then(|r| r.as_array())
        .and_then(|arr| arr.first())
        .and_then(|first| get_str(first, "country"))
        .map(|s| s.to_uppercase())?;
    (cc.len() == 2).then_some(cc)
}

async fn lookup_ptr_via_doh(http: &Client, ip: IpAddr) -> (Option<String>, Option<String>) {
    let IpAddr::V4(v4) = ip else {
        return (None, None);
    };
    let b = v4.octets();
    let ptr_name = format!("{}.{}.{}.{}.in-addr.arpa", b[3], b[2], b[1], b[0]);

    if let Some(ali) = query_doh_ptr_endpoint(
        http,
        &format!("https://dns.alidns.com/resolve?name={ptr_name}&type=12"),
    )
    .await
    {
        return (Some(ali), Some("AliDNS PTR".to_string()));
    }
    if let Some(cf) = query_doh_ptr_endpoint(
        http,
        &format!("https://cloudflare-dns.com/dns-query?name={ptr_name}&type=PTR"),
    )
    .await
    {
        return (Some(cf), Some("Cloudflare PTR".to_string()));
    }
    (None, None)
}

async fn query_doh_ptr_endpoint(http: &Client, url: &str) -> Option<String> {
    let resp = tokio::time::timeout(
        Duration::from_secs(3),
        http.get(url).header(ACCEPT, "application/dns-json").send(),
    )
    .await
    .ok()?
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let root: Value = resp.json().await.ok()?;
    let answers = root.get("Answer")?.as_array()?;
    for item in answers {
        if let Some(d) = get_str(item, "data") {
            return Some(d.trim_end_matches('.').to_string());
        }
    }
    None
}

/// 免费零 Key 查询 Spamhaus ZEN DNSBL（仅将真实 SBL/CSS/XBL/DROP 判为黑名单，绝不误伤家宽动态池 PBL 127.0.0.10-11 或公共解析器限流码 127.255.255.*）
async fn lookup_spamhaus_zen_via_doh(
    http: &Client,
    ip: IpAddr,
) -> Option<(bool, Option<String>)> {
    let IpAddr::V4(v4) = ip else {
        return None;
    };
    let b = v4.octets();
    let qname = format!("{}.{}.{}.{}.zen.spamhaus.org", b[3], b[2], b[1], b[0]);
    let url = format!("https://dns.google/resolve?name={qname}&type=A");
    let resp = tokio::time::timeout(
        Duration::from_secs(3),
        http.get(url).header(ACCEPT, "application/dns-json").send(),
    )
    .await
    .ok()?
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let root: Value = resp.json().await.ok()?;
    let status = root.get("Status").and_then(|v| v.as_i64()).unwrap_or(-1);
    if status == 3 {
        // NXDOMAIN：未在 Spamhaus 任何列表中命中
        return Some((false, None));
    }
    let Some(answers) = root.get("Answer").and_then(|v| v.as_array()) else {
        return None;
    };
    let mut codes = Vec::new();
    for item in answers {
        let Some(data) = get_str(item, "data") else {
            continue;
        };
        let d = data.trim();
        // 过滤公共解析器限流/策略拒绝返回码（127.255.255.252 / 254 / 255）
        if d.starts_with("127.255.255.") {
            return None;
        }
        match d {
            "127.0.0.2" => codes.push("SBL"),
            "127.0.0.3" => codes.push("CSS"),
            "127.0.0.4" | "127.0.0.5" | "127.0.0.6" | "127.0.0.7" => codes.push("XBL"),
            "127.0.0.9" => codes.push("DROP"),
            // 127.0.0.10 / 127.0.0.11 为 PBL 家宽动态池，属于正常 ISP 特征，不计为黑名单
            _ => {}
        }
    }
    if codes.is_empty() {
        Some((false, None))
    } else {
        codes.sort_unstable();
        codes.dedup();
        Some((true, Some(codes.join("+"))))
    }
}

async fn fetch_ipqs_fraud_score(http: &Client, api_key: &str, ip: &str) -> Option<i32> {
    let url = format!(
        "https://ipqualityscore.com/api/json/ip/{api_key}/{ip}?strictness=1&allow_public_access_points=true"
    );
    let resp = http.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let root: Value = resp.json().await.ok()?;
    if root.get("success").and_then(|v| v.as_bool()) == Some(false) {
        return None;
    }
    root.get("fraud_score")
        .and_then(|v| v.as_i64())
        .map(|n| (n as i32).clamp(0, 100))
}
