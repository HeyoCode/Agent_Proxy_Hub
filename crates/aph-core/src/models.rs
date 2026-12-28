//! Agent Proxy Hub 核心领域模型（与前端 TypeScript 与旧版 state.json 100% 兼容）。

use chrono::{DateTime, Datelike, FixedOffset, Local, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use crate::telemetry_models::ModelPricingRule;

/// 生成指定长度的随机短十六进制 ID
pub fn new_short_hex(len: usize) -> String {
    let hex = Uuid::new_v4().simple().to_string();
    hex[..len.min(hex.len())].to_string()
}

/// 项目仓库与版本单一元数据中心
pub struct ProjectMetadata;

impl ProjectMetadata {
    pub const NAME: &'static str = "Agent Proxy Hub";
    pub const VERSION: &'static str = "2.9.4";
    pub const REPO_OWNER: &'static str = "HeyoCode";
    pub const REPO_NAME: &'static str = "Agent_Proxy_Hub";
    pub const REPO_SLUG: &'static str = "HeyoCode/Agent_Proxy_Hub";
    pub const REPO_URL: &'static str = "https://github.com/HeyoCode/Agent_Proxy_Hub";
    pub const CLONE_URL: &'static str = "https://github.com/HeyoCode/Agent_Proxy_Hub.git";
    pub const AUTHOR: &'static str = "Heyo (@HeyoCode)";
    pub const DESCRIPTION: &'static str = "AI 专用独立出口代理与双源用量统计桌面网关 (Windows / macOS)";

    pub fn to_dto() -> ProjectMetadataDto {
        ProjectMetadataDto {
            name: Self::NAME,
            version: Self::VERSION,
            repo_owner: Self::REPO_OWNER,
            repo_name: Self::REPO_NAME,
            repo_slug: Self::REPO_SLUG,
            repo_url: Self::REPO_URL,
            clone_url: Self::CLONE_URL,
            author: Self::AUTHOR,
            description: Self::DESCRIPTION,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMetadataDto {
    pub name: &'static str,
    pub version: &'static str,
    pub repo_owner: &'static str,
    pub repo_name: &'static str,
    pub repo_slug: &'static str,
    pub repo_url: &'static str,
    pub clone_url: &'static str,
    pub author: &'static str,
    pub description: &'static str,
}

// ── 提示伪节点识别正则（与 SubscriptionTrafficParser.IsInformationalNodeName 完全等价） ──

static REMAINING_TRAFFIC_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:剩余流量|可用流量|剩余额度|剩余|Traffic\s*Left|Remaining(?:\s*Traffic)?)\s*[:：=]?\s*([0-9]+(?:\.[0-9]+)?)\s*(TB|GB|MB|KB|TiB|GiB|MiB|T|G|M|B)\b")
        .unwrap()
});

static RESET_DAYS_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:距离下次重置(?:剩余)?|重置剩余|流量重置|下次重置|Reset\s*in)\s*[:：=]?\s*(\d{1,4})\s*(?:天|日|d|days?)\b")
        .unwrap()
});

static EXPIRE_DATE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:套餐到期|到期时间|过期时间|有效期至|到期|Expire(?:s|d)?(?:\s*at|\s*on)?)\s*[:：=]?\s*(\d{4}[-/.年]\d{1,2}[-/.月]\d{1,2})日?")
        .unwrap()
});

static INFO_NODE_PREFIX_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^(?:[\p{So}\s【\[（(]*)(?:剩余流量|可用流量|已用流量|总流量|套餐流量|距离下次重置|流量重置|下次重置|套餐到期|到期时间|过期时间|有效期至|官网|最新官网|备用官网|地址发布|防失联|官方群|群组|公告|通知|提示|客服|使用说明|订阅说明|Expire|Remaining\s*Traffic|Traffic\s*Left)(?:[\]】）)\s:：=\-—|]|$)")
        .unwrap()
});

/// 判断节点名称是否属于非真实代理转发用途的「流量/到期/公告提示伪节点」
pub fn is_informational_node_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    INFO_NODE_PREFIX_RE.is_match(trimmed)
        || REMAINING_TRAFFIC_RE.is_match(trimmed)
        || RESET_DAYS_RE.is_match(trimmed)
        || EXPIRE_DATE_RE.is_match(trimmed)
}

/// 支持的上游代理协议类型（JSON 严格大写，兼容旧版 state.json）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[allow(non_camel_case_types)]
pub enum ProxyProtocol {
    #[default]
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
    WIREGUARD,
}

impl std::fmt::Display for ProxyProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::SOCKS5 => "SOCKS5",
            Self::SOCKS4 => "SOCKS4",
            Self::HTTP => "HTTP",
            Self::HTTPS => "HTTPS",
            Self::DIRECT_PHYSICAL => "DIRECT_PHYSICAL",
            Self::TROJAN => "TROJAN",
            Self::SHADOWSOCKS => "SHADOWSOCKS",
            Self::VLESS => "VLESS",
            Self::HYSTERIA2 => "HYSTERIA2",
            Self::TUIC => "TUIC",
            Self::WIREGUARD => "WIREGUARD",
        };
        f.write_str(s)
    }
}

fn default_node_id() -> String {
    new_short_hex(10)
}
fn default_node_group() -> String {
    "默认分组".to_string()
}
fn default_true() -> bool {
    true
}
fn default_node_status() -> String {
    "unverified".to_string()
}
fn default_exit_ip() -> String {
    "—".to_string()
}
fn default_isp_summary() -> String {
    "待验真".to_string()
}
fn default_ai_reachability() -> Vec<String> {
    vec!["待验真".to_string()]
}

/// 敏感 Extra 键集合（同时兼容 snake_case / kebab-case / camelCase 命名，大小写不敏感匹配）
pub const SENSITIVE_EXTRA_KEYS: &[&str] = &[
    "obfs-password",
    "obfsPassword",
    "private_key",
    "privateKey",
    "preshared_key",
    "presharedKey",
    "password",
];

pub fn is_sensitive_extra_key(key: &str) -> bool {
    SENSITIVE_EXTRA_KEYS
        .iter()
        .any(|k| k.eq_ignore_ascii_case(key))
}

/// 独立代理线路节点配置与实时状态
#[derive(Debug, Clone)]
pub struct ProxyNode {
    pub id: String,
    pub name: String,
    pub group: String,
    pub protocol: ProxyProtocol,
    pub host: String,
    pub port: i32,
    pub username: Option<String>,
    pub password: Option<String>,
    pub has_credential: bool,
    pub method: Option<String>,
    pub sni: Option<String>,
    pub allow_insecure: bool,
    pub insecure_approved: bool,
    pub source_subscription_id: Option<String>,
    pub extra: Option<HashMap<String, String>>,
    pub enabled: bool,

    // 验真与运行状态
    pub status: String,
    pub latency_ms: Option<i32>,
    pub jitter_ms: Option<i32>,
    pub loss_rate_pct: Option<f64>,
    pub recent_latencies_ms: Vec<i32>,
    pub exit_ip: String,
    pub isp_summary: String,
    pub ai_reachability: Vec<String>,
    pub last_checked_at: Option<DateTime<FixedOffset>>,
    pub purity: Option<NodePurityReport>,
}

impl Default for ProxyNode {
    fn default() -> Self {
        Self {
            id: default_node_id(),
            name: String::new(),
            group: default_node_group(),
            protocol: ProxyProtocol::SOCKS5,
            host: String::new(),
            port: 0,
            username: None,
            password: None,
            has_credential: false,
            method: None,
            sni: None,
            allow_insecure: false,
            insecure_approved: true,
            source_subscription_id: None,
            extra: None,
            enabled: true,
            status: default_node_status(),
            latency_ms: None,
            jitter_ms: None,
            loss_rate_pct: None,
            recent_latencies_ms: Vec::new(),
            exit_ip: default_exit_ip(),
            isp_summary: default_isp_summary(),
            ai_reachability: default_ai_reachability(),
            last_checked_at: None,
            purity: None,
        }
    }
}

impl ProxyNode {
    /// 是否需要 L2 sing-box 懒加载扩展引擎承载
    /// （VLESS / Hysteria2 / TUIC / WireGuard，以及 Shadowsocks-2022 / 插件 / Multiplex 节点）
    pub fn requires_sidecar_engine(&self) -> bool {
        if matches!(
            self.protocol,
            ProxyProtocol::VLESS
                | ProxyProtocol::HYSTERIA2
                | ProxyProtocol::TUIC
                | ProxyProtocol::WIREGUARD
        ) {
            return true;
        }
        let has_mux = self.extra.as_ref().is_some_and(|m| {
            m.iter().any(|(k, v)| {
                (k.eq_ignore_ascii_case("multiplex")
                    || k.eq_ignore_ascii_case("mux")
                    || k.eq_ignore_ascii_case("smux"))
                    && (v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("h2mux"))
            })
        });
        if self.protocol == ProxyProtocol::SHADOWSOCKS {
            let method = self
                .method
                .as_deref()
                .unwrap_or("aes-256-gcm")
                .trim()
                .to_ascii_lowercase();
            let is_native_aead = matches!(
                method.as_str(),
                "aes-256-gcm" | "aes-128-gcm" | "chacha20-ietf-poly1305"
            );
            let has_plugin = self
                .extra
                .as_ref()
                .is_some_and(|m| m.keys().any(|k| k.eq_ignore_ascii_case("plugin")));
            return !is_native_aead || has_plugin || has_mux;
        }
        if self.protocol == ProxyProtocol::TROJAN && has_mux {
            return true;
        }
        false
    }

    pub fn engine_kind(&self) -> &'static str {
        if self.requires_sidecar_engine() {
            "sing-box"
        } else {
            "native"
        }
    }

    /// 是否为底层纯 UDP / QUIC 传输的 L2 协议（无法穿透纯 TCP 的 HTTP/HTTPS/SOCKS4 前置中转）
    pub fn is_udp_only_l2(&self) -> bool {
        matches!(
            self.protocol,
            ProxyProtocol::HYSTERIA2 | ProxyProtocol::TUIC | ProxyProtocol::WIREGUARD
        )
    }

    /// 是否为仅支持 TCP 隧道转发的 L1 代理协议
    pub fn is_tcp_only_proxy(&self) -> bool {
        matches!(
            self.protocol,
            ProxyProtocol::HTTP | ProxyProtocol::HTTPS | ProxyProtocol::SOCKS4
        )
    }

    /// 校验双跳链式组合（前置中转 -> 二级落地）的合法性与协议兼容性
    pub fn validate_chain_pair(relay: &ProxyNode, landing: &ProxyNode) -> Result<(), String> {
        if relay.id == landing.id {
            return Err("前置中转不能与落地线路为同一节点".to_string());
        }
        if relay.protocol == ProxyProtocol::DIRECT_PHYSICAL {
            return Err("「物理网卡直出」不能作为前置中转节点".to_string());
        }
        if landing.protocol == ProxyProtocol::DIRECT_PHYSICAL {
            return Err("当前落地线路为「物理网卡直出」，不支持叠加前置中转".to_string());
        }
        if !relay.enabled {
            return Err(format!("前置中转「{}」已被禁用，请先启用或更换节点", relay.name));
        }
        if !landing.enabled {
            return Err(format!("落地线路「{}」已被禁用，请先启用或更换节点", landing.name));
        }
        if relay.allow_insecure && !relay.insecure_approved {
            return Err(format!(
                "前置中转「{}」跳过 TLS 证书校验尚未批准，请先批准风险",
                relay.name
            ));
        }
        if landing.allow_insecure && !landing.insecure_approved {
            return Err(format!(
                "落地线路「{}」跳过 TLS 证书校验尚未批准，请先批准风险",
                landing.name
            ));
        }
        if landing.is_udp_only_l2() && relay.is_tcp_only_proxy() {
            return Err(format!(
                "落地协议 {} 基于 UDP/QUIC 传输，前置中转不支持纯 TCP 协议 {}，请改选 VLESS / Trojan / Shadowsocks / SOCKS5 / Hysteria2 / TUIC / WireGuard",
                landing.protocol, relay.protocol
            ));
        }
        Ok(())
    }

    /// 双跳链式组合是否需要 sing-box 扩展内核参与（第一跳为 L2 或第二跳为 L2 原生 detour）
    pub fn chain_requires_sidecar(relay: &ProxyNode, landing: &ProxyNode) -> bool {
        relay.requires_sidecar_engine() || landing.requires_sidecar_engine()
    }

    pub fn is_info_entry(&self) -> bool {
        is_informational_node_name(&self.name)
    }

    /// VLESS / TUIC 协议的 username 字段实际为 UUID 鉴权凭据
    pub fn is_sensitive_username(&self) -> bool {
        matches!(self.protocol, ProxyProtocol::VLESS | ProxyProtocol::TUIC)
            && self.username.as_deref().is_some_and(|u| !u.is_empty())
    }

    /// 用于去重的唯一指纹（协议 + 主机 + 端口 + 用户名/方法；敏感 UUID 做摘要防泄露）
    pub fn fingerprint(&self) -> String {
        let host = self.host.trim().to_lowercase();
        let raw_user = self.username.as_deref().map(str::trim).unwrap_or("");
        let user_part = if self.is_sensitive_username() {
            let digest = Sha256::digest(raw_user.as_bytes());
            format!("sha256:{}", hex::encode(&digest[..8]))
        } else {
            raw_user.to_string()
        };
        let method = self
            .method
            .as_deref()
            .map(|m| m.trim().to_lowercase())
            .unwrap_or_default();
        format!(
            "{}|{}|{}|{}|{}",
            self.protocol, host, self.port, user_part, method
        )
    }

    /// 节点核心配置不可变指纹摘要（与 C# `ProxyNode.ConfigSnapshotHash` 字节级一致）
    pub fn config_snapshot_hash(&self) -> String {
        let extra_part = match &self.extra {
            Some(map) if !map.is_empty() => {
                let mut pairs: Vec<(String, &str)> = map
                    .iter()
                    .map(|(k, v)| (k.to_lowercase(), v.as_str()))
                    .collect();
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                pairs
                    .into_iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("&")
            }
            _ => String::new(),
        };
        let allow_insecure_str = if self.allow_insecure { "True" } else { "False" };
        let raw = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.protocol,
            self.host.trim().to_lowercase(),
            self.port,
            self.username.as_deref().unwrap_or(""),
            self.password.as_deref().unwrap_or(""),
            self.method.as_deref().unwrap_or(""),
            self.sni.as_deref().unwrap_or(""),
            allow_insecure_str,
            extra_part
        );
        let hash = Sha256::digest(raw.as_bytes());
        hex::encode(&hash[..8])
    }

    /// 生成面向前端与导出接口的脱敏副本（隐藏密码与敏感扩展字段）
    pub fn to_redacted_copy(&self) -> Self {
        let mut extra_has_secret = false;
        let redacted_extra = self.extra.as_ref().map(|map| {
            let mut out = HashMap::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_extra_key(k) && !v.is_empty() {
                    out.insert(k.clone(), "••••••••".to_string());
                    extra_has_secret = true;
                } else {
                    out.insert(k.clone(), v.clone());
                }
            }
            out
        });

        let has_pwd = self.password.as_deref().is_some_and(|p| !p.is_empty());
        let sensitive_user = self.is_sensitive_username();
        Self {
            id: self.id.clone(),
            name: self.name.clone(),
            group: self.group.clone(),
            protocol: self.protocol,
            host: self.host.clone(),
            port: self.port,
            username: if sensitive_user {
                None
            } else {
                self.username.clone()
            },
            password: None,
            has_credential: has_pwd || sensitive_user || self.has_credential || extra_has_secret,
            method: self.method.clone(),
            sni: self.sni.clone(),
            allow_insecure: self.allow_insecure,
            insecure_approved: self.insecure_approved,
            source_subscription_id: self.source_subscription_id.clone(),
            extra: redacted_extra,
            enabled: self.enabled,
            status: self.status.clone(),
            latency_ms: self.latency_ms,
            jitter_ms: self.jitter_ms,
            loss_rate_pct: self.loss_rate_pct,
            recent_latencies_ms: self.recent_latencies_ms.clone(),
            exit_ip: self.exit_ip.clone(),
            isp_summary: self.isp_summary.clone(),
            ai_reachability: self.ai_reachability.clone(),
            last_checked_at: self.last_checked_at,
            purity: self.purity.clone(),
        }
    }
}

/// ProxyNode 的持久化/传输镜像结构（自动注入只读计算字段，反序列化时忽略计算字段）
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProxyNodeWire {
    #[serde(default = "default_node_id")]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default = "default_node_group")]
    group: String,
    #[serde(default)]
    protocol: ProxyProtocol,
    #[serde(default)]
    host: String,
    #[serde(default)]
    port: i32,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    has_credential: bool,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    sni: Option<String>,
    #[serde(default)]
    allow_insecure: bool,
    #[serde(default = "default_true")]
    insecure_approved: bool,
    #[serde(default)]
    source_subscription_id: Option<String>,
    #[serde(default)]
    extra: Option<HashMap<String, String>>,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_node_status")]
    status: String,
    #[serde(default)]
    latency_ms: Option<i32>,
    #[serde(default)]
    jitter_ms: Option<i32>,
    #[serde(default)]
    loss_rate_pct: Option<f64>,
    #[serde(default)]
    recent_latencies_ms: Vec<i32>,
    #[serde(default = "default_exit_ip")]
    exit_ip: String,
    #[serde(default = "default_isp_summary")]
    isp_summary: String,
    #[serde(default = "default_ai_reachability")]
    ai_reachability: Vec<String>,
    #[serde(default)]
    last_checked_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    purity: Option<NodePurityReport>,
    // 计算属性（仅序列化输出给前端，反序列化时容忍存在）
    #[serde(default)]
    requires_sidecar_engine: bool,
    #[serde(default)]
    engine_kind: String,
    #[serde(default)]
    is_info_entry: bool,
    #[serde(default)]
    fingerprint: String,
}

impl Serialize for ProxyNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = ProxyNodeWire {
            id: self.id.clone(),
            name: self.name.clone(),
            group: self.group.clone(),
            protocol: self.protocol,
            host: self.host.clone(),
            port: self.port,
            username: self.username.clone(),
            password: self.password.clone(),
            has_credential: self.has_credential,
            method: self.method.clone(),
            sni: self.sni.clone(),
            allow_insecure: self.allow_insecure,
            insecure_approved: self.insecure_approved,
            source_subscription_id: self.source_subscription_id.clone(),
            extra: self.extra.clone(),
            enabled: self.enabled,
            status: self.status.clone(),
            latency_ms: self.latency_ms,
            jitter_ms: self.jitter_ms,
            loss_rate_pct: self.loss_rate_pct,
            recent_latencies_ms: self.recent_latencies_ms.clone(),
            exit_ip: self.exit_ip.clone(),
            isp_summary: self.isp_summary.clone(),
            ai_reachability: self.ai_reachability.clone(),
            last_checked_at: self.last_checked_at,
            purity: self.purity.clone(),
            requires_sidecar_engine: self.requires_sidecar_engine(),
            engine_kind: self.engine_kind().to_string(),
            is_info_entry: self.is_info_entry(),
            fingerprint: self.fingerprint(),
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ProxyNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let w = ProxyNodeWire::deserialize(deserializer)?;
        Ok(Self {
            id: w.id,
            name: w.name,
            group: w.group,
            protocol: w.protocol,
            host: w.host,
            port: w.port,
            username: w.username,
            password: w.password,
            has_credential: w.has_credential,
            method: w.method,
            sni: w.sni,
            allow_insecure: w.allow_insecure,
            insecure_approved: w.insecure_approved,
            source_subscription_id: w.source_subscription_id,
            extra: w.extra,
            enabled: w.enabled,
            status: w.status,
            latency_ms: w.latency_ms,
            jitter_ms: w.jitter_ms,
            loss_rate_pct: w.loss_rate_pct,
            recent_latencies_ms: w.recent_latencies_ms,
            exit_ip: w.exit_ip,
            isp_summary: w.isp_summary,
            ai_reachability: w.ai_reachability,
            last_checked_at: w.last_checked_at,
            purity: w.purity,
        })
    }
}

fn default_glyph() -> String {
    "AI".to_string()
}
fn default_capture_mode() -> String {
    "独立混合端口 + 环境变量注入".to_string()
}

/// AI 软件独立代理席位
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSeat {
    #[serde(default)]
    pub id: String,
    #[serde(default = "default_glyph")]
    pub glyph: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub process_win: String,
    #[serde(default)]
    pub process_mac: String,
    #[serde(default)]
    pub local_port: i32,
    #[serde(default)]
    pub bound_node_id: Option<String>,
    #[serde(default)]
    pub relay_node_id: Option<String>,
    #[serde(default)]
    pub fallback_node_id: Option<String>,
    /// 开发资源省流分流节点（GitHub / npm / PyPI / 插件商店等走机房，AI 域名死锁主住宅线路）
    #[serde(default)]
    pub dev_split_node_id: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub kill_switch_enabled: bool,
    #[serde(default = "default_true")]
    pub allow_same_group_failover: bool,
    #[serde(default = "default_capture_mode")]
    pub capture_mode: String,
    #[serde(default)]
    pub launch_command_win: Option<String>,
    #[serde(default)]
    pub launch_command_mac: Option<String>,
    #[serde(default)]
    pub expected_country_code: Option<String>,
    #[serde(default)]
    pub custom_no_proxy: Option<String>,
    #[serde(default)]
    pub custom_executable_path: Option<String>,
    #[serde(default)]
    pub bound_node_snapshot_hash: Option<String>,
    #[serde(default)]
    pub relay_node_snapshot_hash: Option<String>,
    #[serde(default)]
    pub has_node_drift: bool,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default)]
    pub is_hidden: bool,
    #[serde(default)]
    pub is_pinned: bool,
}

impl Default for AppSeat {
    fn default() -> Self {
        Self {
            id: String::new(),
            glyph: default_glyph(),
            name: String::new(),
            subtitle: String::new(),
            process_win: String::new(),
            process_mac: String::new(),
            local_port: 0,
            bound_node_id: None,
            relay_node_id: None,
            fallback_node_id: None,
            dev_split_node_id: None,
            enabled: true,
            kill_switch_enabled: true,
            allow_same_group_failover: true,
            capture_mode: default_capture_mode(),
            launch_command_win: None,
            launch_command_mac: None,
            expected_country_code: None,
            custom_no_proxy: None,
            custom_executable_path: None,
            bound_node_snapshot_hash: None,
            relay_node_snapshot_hash: None,
            has_node_drift: false,
            sort_order: 0,
            is_hidden: false,
            is_pinned: false,
        }
    }
}

impl AppSeat {
    pub fn is_instance(&self) -> bool {
        self.id.contains(":inst:")
    }
}

fn default_instance_id() -> String {
    format!("inst-{}", new_short_hex(8))
}
fn default_direct_phy() -> String {
    "direct-phy".to_string()
}

/// 独立数据目录（User-Data / Config Profile）的多开应用实例
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedAppInstance {
    #[serde(default = "default_instance_id")]
    pub id: String,
    #[serde(default)]
    pub base_seat_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub profile_dir: String,
    #[serde(default)]
    pub local_port: i32,
    #[serde(default = "default_direct_phy")]
    pub bound_node_id: String,
    #[serde(default)]
    pub relay_node_id: Option<String>,
    #[serde(default = "default_true")]
    pub kill_switch_enabled: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub extra_args: Option<String>,
    #[serde(default)]
    pub working_directory: Option<String>,
    #[serde(default)]
    pub last_launched_at: Option<DateTime<FixedOffset>>,
}

impl Default for ManagedAppInstance {
    fn default() -> Self {
        Self {
            id: default_instance_id(),
            base_seat_id: String::new(),
            name: String::new(),
            profile_dir: String::new(),
            local_port: 0,
            bound_node_id: default_direct_phy(),
            relay_node_id: None,
            kill_switch_enabled: true,
            enabled: true,
            extra_args: None,
            working_directory: None,
            last_launched_at: None,
        }
    }
}

impl ManagedAppInstance {
    pub fn to_virtual_seat(&self, base_seat: &AppSeat) -> AppSeat {
        // 若分身自身未单独配置前置中转，且与主席位共用同一主线路，则自动继承主席位前置中转
        let inherited_relay = self
            .relay_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                if base_seat.bound_node_id.as_deref() == Some(self.bound_node_id.as_str()) {
                    base_seat.relay_node_id.clone()
                } else {
                    None
                }
            });
        AppSeat {
            id: format!("{}:inst:{}", base_seat.id, self.id),
            glyph: base_seat.glyph.clone(),
            name: format!("{} · {}", base_seat.name, self.name),
            subtitle: format!("多开隔离实例 · {}", self.profile_dir),
            process_win: base_seat.process_win.clone(),
            process_mac: base_seat.process_mac.clone(),
            local_port: self.local_port,
            bound_node_id: Some(self.bound_node_id.clone()),
            relay_node_id: inherited_relay,
            fallback_node_id: None,
            dev_split_node_id: base_seat.dev_split_node_id.clone(),
            enabled: self.enabled,
            kill_switch_enabled: self.kill_switch_enabled,
            allow_same_group_failover: true,
            capture_mode: format!("独立实例 :{}", self.local_port),
            launch_command_win: base_seat.launch_command_win.clone(),
            launch_command_mac: base_seat.launch_command_mac.clone(),
            expected_country_code: base_seat.expected_country_code.clone(),
            custom_no_proxy: base_seat.custom_no_proxy.clone(),
            custom_executable_path: base_seat.custom_executable_path.clone(),
            bound_node_snapshot_hash: None,
            relay_node_snapshot_hash: None,
            has_node_drift: false,
            sort_order: 900,
            is_hidden: false,
            is_pinned: false,
        }
    }
}

fn default_close_action() -> String {
    "minimize_to_tray".to_string()
}
fn default_tray_left_click() -> String {
    "toggle_flyout".to_string()
}
fn default_seat_sort_mode() -> String {
    "frequency".to_string()
}

/// 桌面客户端交互、悬浮监控窗与 WebDAV 跨机同步偏好配置
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubUiPreferences {
    #[serde(default = "default_close_action")]
    pub close_action: String,
    #[serde(default = "default_tray_left_click")]
    pub tray_left_click_action: String,
    #[serde(default)]
    pub mini_card_enabled: bool,
    #[serde(default)]
    pub mini_card_x: Option<i32>,
    #[serde(default)]
    pub mini_card_y: Option<i32>,
    #[serde(default)]
    pub web_dav_url: Option<String>,
    #[serde(default)]
    pub web_dav_username: Option<String>,
    #[serde(default)]
    pub web_dav_password: Option<String>,
    #[serde(default)]
    pub web_dav_sync_passphrase: Option<String>,
    #[serde(default)]
    pub last_web_dav_sync_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub has_web_dav_password: bool,
    #[serde(default)]
    pub has_sync_passphrase: bool,
    #[serde(default)]
    pub web_dav_sync_accounts: bool,
    #[serde(default)]
    pub agy_oauth_client_id: Option<String>,
    #[serde(default)]
    pub agy_oauth_client_secret: Option<String>,
    #[serde(default)]
    pub has_agy_oauth_client_secret: bool,
    #[serde(default)]
    pub last_run_version: Option<String>,
    #[serde(default = "default_seat_sort_mode")]
    pub seat_sort_mode: String,
    /// 账号池配额后台自动刷新间隔（分钟；0 表示关闭，默认 5 分钟）
    #[serde(default = "default_account_quota_refresh_minutes")]
    pub account_quota_refresh_minutes: i32,
    /// 为 true 时后台轮询刷新账号池全部有效账号；默认 false 仅刷新当前激活账号
    #[serde(default)]
    pub account_quota_refresh_all: bool,
    /// 非使用中（待命）账号的独立低频配额刷新间隔（分钟；0 表示仅走 7 天休眠保活；仅在 account_quota_refresh_all = false 时生效）
    #[serde(default)]
    pub inactive_account_quota_refresh_minutes: i32,
    /// 使用中账号是否启用「流量感知智能准实时刷新」（随对话流量自动防抖刷新，空闲退回常规周期；默认 true）
    #[serde(default = "default_account_quota_smart_realtime")]
    pub account_quota_smart_realtime: bool,
    /// 界面语言偏好（"system" | "zh-CN" | "en" | "ru"；全新安装默认 "system"，旧版缺省迁移为 "zh-CN"）
    #[serde(default)]
    pub language: String,
}

fn default_account_quota_refresh_minutes() -> i32 {
    5
}

fn default_account_quota_smart_realtime() -> bool {
    true
}

/// 将任意界面语言偏好规范化为受支持的四态值："system" | "zh-CN" | "en" | "ru"
pub fn normalize_language_pref(raw: &str) -> &'static str {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("zh")
        || t.eq_ignore_ascii_case("zh-cn")
        || t.eq_ignore_ascii_case("zh_cn")
        || t.eq_ignore_ascii_case("zh-hans")
    {
        "zh-CN"
    } else if t.eq_ignore_ascii_case("ru")
        || t.len() >= 3
            && (t[..3].eq_ignore_ascii_case("ru-") || t[..3].eq_ignore_ascii_case("ru_"))
    {
        "ru"
    } else if t.eq_ignore_ascii_case("en")
        || t.len() >= 3
            && (t[..3].eq_ignore_ascii_case("en-") || t[..3].eq_ignore_ascii_case("en_"))
    {
        "en"
    } else {
        "system"
    }
}

/// 综合偏好设置与 HTTP Accept-Language 头解析最终展示语言："zh-CN" | "en" | "ru"
pub fn resolve_ui_locale(pref: &str, accept_language: Option<&str>) -> &'static str {
    match normalize_language_pref(pref) {
        "zh-CN" => "zh-CN",
        "en" => "en",
        "ru" => "ru",
        _ => {
            if let Some(al) = accept_language {
                for item in al.split(',') {
                    let tag = item
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    if tag.starts_with("ru") {
                        return "ru";
                    }
                    if tag.starts_with("zh") {
                        return "zh-CN";
                    }
                    if tag.starts_with("en") {
                        return "en";
                    }
                }
            }
            "en"
        }
    }
}

impl Default for HubUiPreferences {
    fn default() -> Self {
        Self {
            close_action: default_close_action(),
            tray_left_click_action: default_tray_left_click(),
            mini_card_enabled: false,
            mini_card_x: None,
            mini_card_y: None,
            web_dav_url: None,
            web_dav_username: None,
            web_dav_password: None,
            web_dav_sync_passphrase: None,
            last_web_dav_sync_at: None,
            has_web_dav_password: false,
            has_sync_passphrase: false,
            web_dav_sync_accounts: false,
            agy_oauth_client_id: None,
            agy_oauth_client_secret: None,
            has_agy_oauth_client_secret: false,
            last_run_version: None,
            seat_sort_mode: default_seat_sort_mode(),
            account_quota_refresh_minutes: default_account_quota_refresh_minutes(),
            account_quota_refresh_all: false,
            inactive_account_quota_refresh_minutes: 0,
            account_quota_smart_realtime: default_account_quota_smart_realtime(),
            language: "system".to_string(),
        }
    }
}

impl HubUiPreferences {
    pub fn to_redacted_copy(&self) -> Self {
        let has_pwd = self.web_dav_password.as_deref().is_some_and(|s| !s.is_empty());
        let has_pass = self
            .web_dav_sync_passphrase
            .as_deref()
            .is_some_and(|s| !s.is_empty());
        let has_oauth_secret = self
            .agy_oauth_client_secret
            .as_deref()
            .is_some_and(|s| !s.is_empty());
        Self {
            close_action: self.close_action.clone(),
            tray_left_click_action: self.tray_left_click_action.clone(),
            mini_card_enabled: self.mini_card_enabled,
            mini_card_x: self.mini_card_x,
            mini_card_y: self.mini_card_y,
            web_dav_url: self.web_dav_url.clone(),
            web_dav_username: self.web_dav_username.clone(),
            web_dav_password: if has_pwd {
                Some("••••••••".to_string())
            } else {
                None
            },
            web_dav_sync_passphrase: if has_pass {
                Some("••••••••".to_string())
            } else {
                None
            },
            last_web_dav_sync_at: self.last_web_dav_sync_at,
            has_web_dav_password: has_pwd || self.has_web_dav_password,
            has_sync_passphrase: has_pass || self.has_sync_passphrase,
            web_dav_sync_accounts: self.web_dav_sync_accounts,
            agy_oauth_client_id: self.agy_oauth_client_id.clone(),
            agy_oauth_client_secret: if has_oauth_secret {
                Some("••••••••".to_string())
            } else {
                None
            },
            has_agy_oauth_client_secret: has_oauth_secret || self.has_agy_oauth_client_secret,
            last_run_version: self.last_run_version.clone(),
            seat_sort_mode: if self.seat_sort_mode.eq_ignore_ascii_case("manual") {
                "manual".to_string()
            } else {
                "frequency".to_string()
            },
            account_quota_refresh_minutes: self.account_quota_refresh_minutes.clamp(0, 120),
            account_quota_refresh_all: self.account_quota_refresh_all,
            inactive_account_quota_refresh_minutes: self
                .inactive_account_quota_refresh_minutes
                .clamp(0, 10080),
            account_quota_smart_realtime: self.account_quota_smart_realtime
                && self.account_quota_refresh_minutes > 0,
            language: if self.language.trim().is_empty() {
                if self.last_run_version.is_some() {
                    "zh-CN".to_string()
                } else {
                    "system".to_string()
                }
            } else {
                normalize_language_pref(&self.language).to_string()
            },
        }
    }
}

fn default_sub_id() -> String {
    format!("sub_{}", new_short_hex(8))
}
fn default_sub_group() -> String {
    "订阅导入池".to_string()
}

/// 订阅源持久化实体
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionSource {
    #[serde(default = "default_sub_id")]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_sub_group")]
    pub group: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub auto_refresh_hours: i32,
    #[serde(default)]
    pub last_synced_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub node_count: i32,
    #[serde(default)]
    pub drift_count: i32,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub upload_bytes: Option<i64>,
    #[serde(default)]
    pub download_bytes: Option<i64>,
    #[serde(default)]
    pub total_bytes: Option<i64>,
    #[serde(default)]
    pub remaining_bytes: Option<i64>,
    #[serde(default)]
    pub expire_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub reset_in_days: Option<i32>,
    #[serde(default)]
    pub info_entry_count: i32,
}

impl Default for SubscriptionSource {
    fn default() -> Self {
        Self {
            id: default_sub_id(),
            name: String::new(),
            group: default_sub_group(),
            url: String::new(),
            proxy_url: None,
            auto_refresh_hours: 0,
            last_synced_at: None,
            node_count: 0,
            drift_count: 0,
            last_error: None,
            upload_bytes: None,
            download_bytes: None,
            total_bytes: None,
            remaining_bytes: None,
            expire_at: None,
            reset_in_days: None,
            info_entry_count: 0,
        }
    }
}

impl SubscriptionSource {
    pub fn to_public_dto(&self) -> SubscriptionPublicDto {
        let (host_hint, masked_url) = match url::Url::parse(&self.url) {
            Ok(parsed) => {
                let host = parsed.host_str().unwrap_or("未知订阅源").to_string();
                let masked = format!("{}://{}/***", parsed.scheme(), host);
                (host, masked)
            }
            Err(_) => ("未知订阅源".to_string(), "***".to_string()),
        };

        SubscriptionPublicDto {
            id: self.id.clone(),
            name: if self.name.trim().is_empty() {
                host_hint.clone()
            } else {
                self.name.clone()
            },
            group: self.group.clone(),
            host_hint,
            masked_url,
            proxy_url: self.proxy_url.as_deref().map(|raw| {
                let trimmed = raw.trim();
                if let Ok(mut parsed) = url::Url::parse(trimmed) {
                    if !parsed.username().is_empty() || parsed.password().is_some() {
                        let _ = parsed.set_username("***");
                        if parsed.password().is_some() {
                            let _ = parsed.set_password(Some("***"));
                        }
                        return parsed.to_string();
                    }
                }
                trimmed.to_string()
            }),
            auto_refresh_hours: self.auto_refresh_hours,
            last_synced_at: self.last_synced_at,
            node_count: self.node_count,
            drift_count: self.drift_count,
            last_error: self.last_error.clone(),
            upload_bytes: self.upload_bytes,
            download_bytes: self.download_bytes,
            total_bytes: self.total_bytes,
            remaining_bytes: self.remaining_bytes,
            expire_at: self.expire_at,
            reset_in_days: self.reset_in_days,
            info_entry_count: self.info_entry_count,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionPublicDto {
    pub id: String,
    pub name: String,
    pub group: String,
    pub host_hint: String,
    pub masked_url: String,
    pub proxy_url: Option<String>,
    pub auto_refresh_hours: i32,
    pub last_synced_at: Option<DateTime<FixedOffset>>,
    pub node_count: i32,
    pub drift_count: i32,
    pub last_error: Option<String>,
    pub upload_bytes: Option<i64>,
    pub download_bytes: Option<i64>,
    pub total_bytes: Option<i64>,
    pub remaining_bytes: Option<i64>,
    pub expire_at: Option<DateTime<FixedOffset>>,
    pub reset_in_days: Option<i32>,
    pub info_entry_count: i32,
}

fn default_billing_mode() -> String {
    "auto".to_string()
}
fn default_poll_minutes() -> i32 {
    5
}

/// 单席位配额窗口与预算规则配置
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatQuotaRule {
    #[serde(default = "default_billing_mode")]
    pub billing_mode: String,
    #[serde(default)]
    pub primary_window_minutes: Option<i32>,
    #[serde(default)]
    pub primary_limit: Option<f64>,
    #[serde(default)]
    pub secondary_window_minutes: Option<i32>,
    #[serde(default)]
    pub secondary_limit: Option<f64>,
    #[serde(default)]
    pub daily_budget_usd: Option<f64>,
    #[serde(default)]
    pub weekly_reset_day_of_week: Option<i32>,
    #[serde(default)]
    pub weekly_reset_hour: Option<i32>,
    #[serde(default)]
    pub external_command: Option<String>,
    #[serde(default = "default_poll_minutes")]
    pub external_poll_minutes: i32,
    #[serde(default)]
    pub reset_since: Option<DateTime<FixedOffset>>,
}

impl Default for SeatQuotaRule {
    fn default() -> Self {
        Self {
            billing_mode: default_billing_mode(),
            primary_window_minutes: None,
            primary_limit: None,
            secondary_window_minutes: None,
            secondary_limit: None,
            daily_budget_usd: None,
            weekly_reset_day_of_week: None,
            weekly_reset_hour: None,
            external_command: None,
            external_poll_minutes: default_poll_minutes(),
            reset_since: None,
        }
    }
}

fn default_warn_percent() -> i32 {
    65
}
fn default_critical_percent() -> i32 {
    85
}

/// 全局预算护栏与分席位配额水位配置
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaBudgetSettings {
    #[serde(default)]
    pub daily_budget_usd: f64,
    #[serde(default)]
    pub monthly_budget_usd: f64,
    #[serde(default = "default_warn_percent")]
    pub warn_percent: i32,
    #[serde(default = "default_critical_percent")]
    pub critical_percent: i32,
    #[serde(default)]
    pub enable_claude_oauth_quota: bool,
    #[serde(default)]
    pub enable_copilot_quota: bool,
    #[serde(default)]
    pub enable_cursor_quota: bool,
    #[serde(default = "default_poll_minutes")]
    pub claude_oauth_poll_minutes: i32,
    #[serde(default)]
    pub seat_rules: HashMap<String, SeatQuotaRule>,
}

impl Default for QuotaBudgetSettings {
    fn default() -> Self {
        Self {
            daily_budget_usd: 0.0,
            monthly_budget_usd: 0.0,
            warn_percent: default_warn_percent(),
            critical_percent: default_critical_percent(),
            enable_claude_oauth_quota: false,
            enable_copilot_quota: false,
            enable_cursor_quota: false,
            claude_oauth_poll_minutes: default_poll_minutes(),
            seat_rules: HashMap::new(),
        }
    }
}

impl QuotaBudgetSettings {
    /// 大小写不敏感查找席位配额规则
    pub fn get_seat_rule(&self, seat_id: &str) -> Option<&SeatQuotaRule> {
        if let Some(v) = self.seat_rules.get(seat_id) {
            return Some(v);
        }
        self.seat_rules
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(seat_id))
            .map(|(_, v)| v)
    }

    /// 大小写不敏感写入/覆盖席位配额规则
    pub fn set_seat_rule(&mut self, seat_id: &str, rule: SeatQuotaRule) {
        let existing_key = self
            .seat_rules
            .keys()
            .find(|k| k.eq_ignore_ascii_case(seat_id))
            .cloned();
        if let Some(k) = existing_key {
            self.seat_rules.insert(k, rule);
        } else {
            self.seat_rules.insert(seat_id.to_string(), rule);
        }
    }
}

fn now_local_fixed() -> DateTime<FixedOffset> {
    Local::now().fixed_offset()
}

/// 席位启动前出口国家核验记录
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CountryCheckRecord {
    #[serde(default = "now_local_fixed")]
    pub timestamp: DateTime<FixedOffset>,
    #[serde(default)]
    pub seat_id: String,
    #[serde(default)]
    pub expected_country: Option<String>,
    #[serde(default)]
    pub observed_country: Option<String>,
    #[serde(default = "default_exit_ip")]
    pub exit_ip: String,
    #[serde(default)]
    pub latency_ms: Option<i32>,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub reason: String,
}

fn default_outcome() -> String {
    "OK".to_string()
}

/// 单席位近期穿透连接审计摘要
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentConnectionEntry {
    #[serde(default = "now_local_fixed")]
    pub timestamp: DateTime<FixedOffset>,
    #[serde(default)]
    pub seat_id: String,
    #[serde(default)]
    pub target_host: String,
    #[serde(default)]
    pub target_port: i32,
    #[serde(default)]
    pub sni_recovered: bool,
    #[serde(default)]
    pub route_summary: String,
    #[serde(default)]
    pub bytes_tx: i64,
    #[serde(default)]
    pub bytes_rx: i64,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default = "default_outcome")]
    pub outcome: String,
}

fn default_adapter_status() -> String {
    "Down".to_string()
}

/// 本机网络适配器信息
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAdapterInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub interface_index: i32,
    #[serde(default, rename = "iPv4Address", alias = "ipv4Address")]
    pub ipv4_address: Option<String>,
    #[serde(default, rename = "iPv6InterfaceIndex", alias = "ipv6InterfaceIndex")]
    pub ipv6_interface_index: i32,
    #[serde(default, rename = "iPv6Address", alias = "ipv6Address")]
    pub ipv6_address: Option<String>,
    #[serde(default)]
    pub gateway_address: Option<String>,
    #[serde(default = "default_adapter_status")]
    pub status: String,
    #[serde(default)]
    pub is_virtual_or_tunnel: bool,
    #[serde(default)]
    pub exclusion_reason: Option<String>,
    #[serde(default)]
    pub is_selected: bool,
}

impl Default for NetworkAdapterInfo {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            interface_index: 0,
            ipv4_address: None,
            ipv6_interface_index: 0,
            ipv6_address: None,
            gateway_address: None,
            status: default_adapter_status(),
            is_virtual_or_tunnel: false,
            exclusion_reason: None,
            is_selected: false,
        }
    }
}

fn default_mixed_port() -> i32 {
    17890
}
fn default_doh_ip() -> String {
    "223.5.5.5".to_string()
}

/// 网络隔离与防干扰全局配置
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IsolationSettings {
    #[serde(default = "default_mixed_port")]
    pub default_mixed_port: i32,
    #[serde(default)]
    pub locked_physical_nic_id: Option<String>,
    #[serde(default = "default_true")]
    pub auto_bypass_virtual_nics: bool,
    #[serde(default = "default_true")]
    pub tls_sni_recovery_enabled: bool,
    #[serde(default = "default_true")]
    pub force_remote_dns: bool,
    #[serde(default = "default_true")]
    pub direct_physical_doh_enabled: bool,
    #[serde(default = "default_doh_ip")]
    pub doh_server_ip: String,
    #[serde(default = "default_true")]
    pub global_kill_switch: bool,
    #[serde(default)]
    pub enable_ipv6: bool,
    #[serde(default)]
    pub custom_sing_box_path: Option<String>,
    #[serde(default = "default_true")]
    pub auto_health_check_enabled: bool,
    #[serde(default = "default_poll_minutes")]
    pub auto_health_check_minutes: i32,
    #[serde(default = "default_true")]
    pub inject_web_rtc_guard: bool,
    #[serde(default)]
    pub align_exit_timezone_on_launch: bool,
    #[serde(default = "default_true")]
    pub external_network_enabled: bool,
    #[serde(default)]
    pub ipqs_api_key: Option<String>,
    #[serde(default)]
    pub has_ipqs_api_key: bool,
    #[serde(default)]
    pub ip_api_is_key: Option<String>,
    #[serde(default)]
    pub has_ip_api_is_key: bool,
}

impl Default for IsolationSettings {
    fn default() -> Self {
        Self {
            default_mixed_port: default_mixed_port(),
            locked_physical_nic_id: None,
            auto_bypass_virtual_nics: true,
            tls_sni_recovery_enabled: true,
            force_remote_dns: true,
            direct_physical_doh_enabled: true,
            doh_server_ip: default_doh_ip(),
            global_kill_switch: true,
            enable_ipv6: false,
            custom_sing_box_path: None,
            auto_health_check_enabled: true,
            auto_health_check_minutes: 5,
            inject_web_rtc_guard: true,
            align_exit_timezone_on_launch: false,
            external_network_enabled: true,
            ipqs_api_key: None,
            has_ipqs_api_key: false,
            ip_api_is_key: None,
            has_ip_api_is_key: false,
        }
    }
}

impl IsolationSettings {
    pub fn to_redacted_copy(&self) -> Self {
        let has_ipqs = self.ipqs_api_key.as_deref().is_some_and(|s| !s.is_empty());
        let has_ipapi = self.ip_api_is_key.as_deref().is_some_and(|s| !s.is_empty());
        Self {
            ipqs_api_key: None,
            has_ipqs_api_key: has_ipqs || self.has_ipqs_api_key,
            ip_api_is_key: None,
            has_ip_api_is_key: has_ipapi || self.has_ip_api_is_key,
            ..self.clone()
        }
    }
}

fn default_tone_ok() -> String {
    "ok".to_string()
}
fn default_grade() -> String {
    "B".to_string()
}
fn default_grade_label() -> String {
    "待评估".to_string()
}
fn default_tone_indigo() -> String {
    "indigo".to_string()
}
fn default_unknown() -> String {
    "unknown".to_string()
}
fn default_neutral() -> String {
    "neutral".to_string()
}
fn default_medium() -> String {
    "medium".to_string()
}

/// 线路纯净度五维评分中的单项维度得分
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodePurityDimension {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub score: i32,
    #[serde(default)]
    pub max_score: i32,
    #[serde(default)]
    pub detail: String,
    #[serde(default = "default_tone_ok")]
    pub tone: String,
}

/// 线路纯净度与 AI 风控量化报告（0-100 分，越高越纯净）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodePurityReport {
    #[serde(default)]
    pub score: i32,
    #[serde(default = "default_grade")]
    pub grade: String,
    #[serde(default = "default_grade_label")]
    pub grade_label: String,
    #[serde(default = "default_tone_indigo")]
    pub tone: String,
    #[serde(default)]
    pub asn: Option<String>,
    #[serde(default)]
    pub asn_org: Option<String>,
    #[serde(default = "default_unknown")]
    pub asn_type: String,
    #[serde(default)]
    pub is_dual_isp: bool,
    #[serde(default)]
    pub ptr_record: Option<String>,
    #[serde(default = "default_neutral")]
    pub ptr_category: String,
    #[serde(default)]
    pub country_code: Option<String>,
    #[serde(default)]
    pub asn_country_code: Option<String>,
    #[serde(default)]
    pub is_broadcast_ip: bool,
    #[serde(default)]
    pub exit_timezone: Option<String>,
    #[serde(default)]
    pub is_proxy_or_vpn: bool,
    #[serde(default)]
    pub is_tor: bool,
    #[serde(default)]
    pub is_abuser: bool,
    #[serde(default)]
    pub ipqs_fraud_score: Option<i32>,
    #[serde(default)]
    pub proxy_check_risk: Option<i32>,
    #[serde(default)]
    pub peering_db_type: Option<String>,
    #[serde(default = "default_medium")]
    pub confidence: String,
    #[serde(default)]
    pub data_sources: Vec<String>,
    #[serde(default)]
    pub multi_source_amplified: bool,
    #[serde(default)]
    pub cloudflare_challenged: bool,
    #[serde(default)]
    pub risk_flags: Vec<String>,
    #[serde(default)]
    pub recommendations: Vec<String>,
    #[serde(default)]
    pub analyzed_exit_ip: Option<String>,
    #[serde(default)]
    pub ai_probe_signature: Option<String>,
    #[serde(default)]
    pub dimensions: Vec<NodePurityDimension>,
    #[serde(default = "now_local_fixed")]
    pub checked_at: DateTime<FixedOffset>,
}

impl Default for NodePurityReport {
    fn default() -> Self {
        Self {
            score: 0,
            grade: default_grade(),
            grade_label: default_grade_label(),
            tone: default_tone_indigo(),
            asn: None,
            asn_org: None,
            asn_type: default_unknown(),
            is_dual_isp: false,
            ptr_record: None,
            ptr_category: default_neutral(),
            country_code: None,
            asn_country_code: None,
            is_broadcast_ip: false,
            exit_timezone: None,
            is_proxy_or_vpn: false,
            is_tor: false,
            is_abuser: false,
            ipqs_fraud_score: None,
            proxy_check_risk: None,
            peering_db_type: None,
            confidence: default_medium(),
            data_sources: Vec::new(),
            multi_source_amplified: false,
            cloudflare_challenged: false,
            risk_flags: Vec::new(),
            recommendations: Vec::new(),
            analyzed_exit_ip: None,
            ai_probe_signature: None,
            dimensions: Vec::new(),
            checked_at: now_local_fixed(),
        }
    }
}

/// 单席位综合风控预警摘要
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatRiskAlertDto {
    #[serde(default)]
    pub seat_id: String,
    #[serde(default = "default_tone_ok")]
    pub level: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(default)]
    pub shared_exit_ip_seats: Vec<String>,
    #[serde(default)]
    pub timezone_mismatch_hint: Option<String>,
    #[serde(default)]
    pub recommended_node_id: Option<String>,
    #[serde(default)]
    pub recommended_node_name: Option<String>,
    #[serde(default)]
    pub recommended_node_score: Option<i32>,
}

fn default_host_api_port() -> i32 {
    17880
}

fn default_account_id() -> String {
    format!("acct_{}", new_short_hex(8))
}

fn default_account_platform() -> String {
    "antigravity".to_string()
}

fn default_auth_mode() -> String {
    "oauth".to_string()
}

fn default_account_status() -> String {
    "unverified".to_string()
}

/// 单账号分模型/分窗口实时配额进度条项
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountQuotaBucket {
    /// 规范化键名，如 "gemini:5h" | "gemini:weekly" | "claude:5h" | "claude:weekly"
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub label: String,
    /// 周期标识："5h" | "weekly" | 其他
    #[serde(default)]
    pub period: Option<String>,
    /// 剩余百分比 0..=100
    #[serde(default)]
    pub remaining_percent: i32,
    #[serde(default)]
    pub reset_at: Option<String>,
    #[serde(default)]
    pub reset_hint: Option<String>,
    /// 当对应模型族周配额耗尽（0%）导致 5h 窗口实际不可用时为 true（对标 cockpit-tools blockedByWeekly）
    #[serde(default)]
    pub blocked_by_weekly: bool,
    /// "ok" | "indigo" | "warn" | "critical"
    #[serde(default = "default_tone_ok")]
    pub tone: String,
}

/// 单账号实时订阅等级与配额快照（支持 Antigravity 及后续多服务商扩展）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountQuotaSnapshot {
    #[serde(default)]
    pub plan_tier: Option<String>,
    #[serde(default)]
    pub plan_label: Option<String>,
    /// 上游接口返回的可选订阅/会员到期日期（规范化 YYYY-MM-DD）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_expires_at: Option<String>,
    #[serde(default)]
    pub buckets: Vec<AccountQuotaBucket>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub fetched_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub error: Option<String>,
}

/// 校验并归一化会员到期日期字符串为标准 `YYYY-MM-DD` 格式：
/// - 支持纯日期 `YYYY-MM-DD`、`YYYY/M/D`、`YYYY.M.D`（严格要求全 ASCII 数字，拒绝带符号或多余后缀）
/// - 支持标准 `YYYY-MM-DD HH:MM:SS` 以及 RFC3339 时间戳（RFC3339 统一转为 UTC 日期，与时间戳口径一致）
/// - 严格按真实日历校验（拒绝如 2026-02-30 等非法日期）
pub fn normalize_membership_expires_at(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("会员到期日期不能为空".to_string());
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let d = dt.with_timezone(&Utc).date_naive();
        if !(2000..=2199).contains(&d.year()) {
            return Err("会员到期年份需在 2000 至 2199 之间".to_string());
        }
        return Ok(d.format("%Y-%m-%d").to_string());
    }
    if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        let d = ndt.date();
        if !(2000..=2199).contains(&d.year()) {
            return Err("会员到期年份需在 2000 至 2199 之间".to_string());
        }
        return Ok(d.format("%Y-%m-%d").to_string());
    }
    let normalized_sep = trimmed.replace(['/', '.'], "-");
    let parts: Vec<&str> = normalized_sep.split('-').collect();
    if parts.len() != 3
        || parts[0].len() != 4
        || !(1..=2).contains(&parts[1].len())
        || !(1..=2).contains(&parts[2].len())
        || !parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("会员到期日期格式无效，请使用 YYYY-MM-DD（例如 2027-01-24）".to_string());
    }
    let year: i32 = parts[0]
        .parse()
        .map_err(|_| "会员到期日期年份无效，请使用 YYYY-MM-DD".to_string())?;
    let month: u32 = parts[1]
        .parse()
        .map_err(|_| "会员到期日期月份无效，请使用 YYYY-MM-DD".to_string())?;
    let day: u32 = parts[2]
        .parse()
        .map_err(|_| "会员到期日期天数无效，请使用 YYYY-MM-DD".to_string())?;
    if !(2000..=2199).contains(&year) {
        return Err("会员到期年份需在 2000 至 2199 之间".to_string());
    }
    let Some(date) = chrono::NaiveDate::from_ymd_opt(year, month, day) else {
        return Err(format!("会员到期日期无效（{trimmed} 不是合法的日历日期）"));
    };
    Ok(date.format("%Y-%m-%d").to_string())
}

/// 将 Unix 秒级时间戳安全转换为 UTC `YYYY-MM-DD` 日期字符串（供上游接口订阅截止时间归一化）
pub fn format_unix_ts_as_date(ts: i64) -> Option<String> {
    if ts <= 0 {
        return None;
    }
    let dt = DateTime::<Utc>::from_timestamp(ts, 0)?;
    let d = dt.date_naive();
    if !(2000..=2199).contains(&d.year()) {
        return None;
    }
    Some(d.format("%Y-%m-%d").to_string())
}

/// 纳管 AI 多账号持久化模型（敏感字段均经 CredentialVault 加密落盘，列表绝不明文暴露）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedAccount {
    #[serde(default = "default_account_id")]
    pub id: String,
    #[serde(default = "default_account_platform")]
    pub platform: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// 账号接入来源："oauth" | "rt" | "local" | "device_code" | "api_key"
    #[serde(default)]
    pub source: String,
    /// 认证形态："oauth" | "api_key" | "token" | "device_code" | "local"
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    /// 平台非敏感元数据（如 chatgpt_account_id / workspace_id / api_base_url / model_override / org_uuid）
    #[serde(default)]
    pub provider_meta: std::collections::BTreeMap<String, String>,
    /// 平台特有敏感凭据 JSON（如 apiKey，持久化时整块加密，公共 DTO 严格脱敏）
    #[serde(default)]
    pub extra_secrets: Option<String>,
    /// 订阅类型角标（如 "ULTRA" | "PRO" | "PLUS" | "MAX" | "TEAM" | "FREE"），自动识别或手动覆盖
    #[serde(default)]
    pub plan_tier: Option<String>,
    /// 会员 / 订阅到期日期（标准格式 YYYY-MM-DD；手动设置优先，未设置时兼容回退上游接口同步值）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership_expires_at: Option<String>,
    /// 实时分模型配额与用量快照（持久化缓存，刷新账号时自动更新）
    #[serde(default)]
    pub quota: Option<AccountQuotaSnapshot>,
    /// OAuth Refresh Token（持久化时加密）
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// OAuth Access Token（持久化时加密）
    #[serde(default)]
    pub access_token: Option<String>,
    /// OAuth ID Token（持久化时加密）
    #[serde(default)]
    pub id_token: Option<String>,
    /// Access Token 过期 Unix 时间戳（秒）
    #[serde(default)]
    pub expiry_timestamp: i64,
    /// 可选账号登录密码（持久化时加密）
    #[serde(default)]
    pub account_password: Option<String>,
    /// 可选辅助邮箱 / 密保邮箱（持久化时加密）
    #[serde(default)]
    pub recovery_email: Option<String>,
    /// 可选 2FA TOTP 密钥（标准化 Base32，持久化时加密）
    #[serde(default)]
    pub totp_secret: Option<String>,
    /// 账号专属绑定的出口节点 ID（为空则跟随席位当前绑定线路）
    #[serde(default)]
    pub bound_node_id: Option<String>,
    /// "valid" | "verify_required" | "region_blocked" | "revoked" | "banned" | "unverified"
    #[serde(default = "default_account_status")]
    pub status: String,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default = "now_local_fixed")]
    pub created_at: DateTime<FixedOffset>,
    #[serde(default)]
    pub last_refreshed_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub last_switched_at: Option<DateTime<FixedOffset>>,
}

impl Default for ManagedAccount {
    fn default() -> Self {
        Self {
            id: default_account_id(),
            platform: default_account_platform(),
            email: String::new(),
            display_name: None,
            label: None,
            source: "rt".to_string(),
            auth_mode: default_auth_mode(),
            provider_meta: std::collections::BTreeMap::new(),
            extra_secrets: None,
            plan_tier: None,
            membership_expires_at: None,
            quota: None,
            refresh_token: None,
            access_token: None,
            id_token: None,
            expiry_timestamp: 0,
            account_password: None,
            recovery_email: None,
            totp_secret: None,
            bound_node_id: None,
            status: default_account_status(),
            last_error: None,
            created_at: now_local_fixed(),
            last_refreshed_at: None,
            last_switched_at: None,
        }
    }
}

impl ManagedAccount {
    /// 读取加密扩展凭据 JSON 中的任意键值（如 apiKey / kiro_client_id / kiro_client_secret，仅内存使用）
    pub fn extra_secret_field(&self, key: &str) -> Option<String> {
        let raw = self.extra_secrets.as_deref()?.trim();
        if raw.is_empty() {
            return None;
        }
        let val: serde_json::Value = serde_json::from_str(raw).ok()?;
        val.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// 写入或移除加密扩展凭据 JSON 中的指定键值
    pub fn set_extra_secret_field(&mut self, key: &str, value: Option<String>) {
        let mut obj = self
            .extra_secrets
            .as_deref()
            .and_then(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).ok())
            .unwrap_or_default();
        match value.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(v) => {
                obj.insert(key.to_string(), serde_json::Value::String(v.to_string()));
            }
            None => {
                obj.remove(key);
            }
        }
        self.extra_secrets = if obj.is_empty() {
            None
        } else {
            serde_json::to_string(&obj).ok()
        };
    }

    /// 读取加密扩展凭据中的 API Key 明文（仅内存使用，切勿直接下发至公共列表接口）
    pub fn api_key_secret(&self) -> Option<String> {
        self.extra_secret_field("apiKey")
            .or_else(|| self.extra_secret_field("api_key"))
    }

    /// 写入或清空加密扩展凭据中的 API Key
    pub fn set_api_key_secret(&mut self, api_key: Option<String>) {
        let mut obj = self
            .extra_secrets
            .as_deref()
            .and_then(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).ok())
            .unwrap_or_default();
        obj.remove("api_key");
        match api_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(k) => {
                obj.insert("apiKey".to_string(), serde_json::Value::String(k.to_string()));
            }
            None => {
                obj.remove("apiKey");
            }
        }
        self.extra_secrets = if obj.is_empty() {
            None
        } else {
            serde_json::to_string(&obj).ok()
        };
    }

    /// 统一计算生效的会员到期日期：
    /// 1) 优先返回用户手动设置或备份还原的 `membership_expires_at`
    /// 2) 若用户显式清空过（`membership_expires_suppressed == "1"`），屏蔽上游自动同步值防止刷新复活
    /// 3) 否则回退读取 `quota.subscription_expires_at` 或 `provider_meta["subscription_active_until"]`
    pub fn effective_membership_expires_at(&self) -> Option<String> {
        if let Some(manual) = self
            .membership_expires_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(manual.to_string());
        }
        if self
            .provider_meta
            .get("membership_expires_suppressed")
            .map(|s| s.trim() == "1")
            .unwrap_or(false)
        {
            return None;
        }
        self.quota
            .as_ref()
            .and_then(|q| q.subscription_expires_at.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.provider_meta
                    .get("subscription_active_until")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
    }

    /// 导出脱敏公共 DTO（绝不包含任何 Token、API Key、密码、辅助邮箱或 2FA 密钥明文）
    pub fn to_public_dto(
        &self,
        active_email_hint: Option<&str>,
        active_rt_hint: Option<&str>,
    ) -> AccountPublicDto {
        self.to_public_dto_ext(active_email_hint, active_rt_hint, None)
    }

    /// 支持同时按 Refresh Token / 邮箱 / API Key 比对当前本机激活状态
    pub fn to_public_dto_ext(
        &self,
        active_email_hint: Option<&str>,
        active_rt_hint: Option<&str>,
        active_api_key_hint: Option<&str>,
    ) -> AccountPublicDto {
        let is_active_by_rt = active_rt_hint
            .filter(|s| !s.is_empty())
            .zip(self.refresh_token.as_deref().filter(|s| !s.is_empty()))
            .is_some_and(|(a, b)| a == b);
        let is_active_by_api_key = active_api_key_hint
            .filter(|s| !s.trim().is_empty())
            .zip(self.api_key_secret())
            .is_some_and(|(a, b)| a == b);
        let is_active_by_email = active_email_hint
            .filter(|s| !s.trim().is_empty())
            .is_some_and(|e| {
                !self.email.trim().is_empty()
                    && e.eq_ignore_ascii_case(&self.email)
                    && !self.auth_mode.eq_ignore_ascii_case("api_key")
            });
        let is_active = is_active_by_rt || is_active_by_api_key || is_active_by_email;
        let has_api_key = self.api_key_secret().is_some();

        AccountPublicDto {
            id: self.id.clone(),
            platform: self.platform.clone(),
            email: self.email.clone(),
            display_name: self.display_name.clone(),
            label: self.label.clone(),
            source: if self.source.trim().is_empty() {
                "rt".to_string()
            } else {
                self.source.clone()
            },
            auth_mode: if self.auth_mode.trim().is_empty() {
                default_auth_mode()
            } else {
                self.auth_mode.clone()
            },
            provider_meta: self.provider_meta.clone(),
            plan_tier: self
                .plan_tier
                .clone()
                .or_else(|| self.quota.as_ref().and_then(|q| q.plan_tier.clone())),
            membership_expires_at: self.effective_membership_expires_at(),
            quota: self.quota.clone(),
            bound_node_id: self.bound_node_id.clone(),
            status: self.status.clone(),
            last_error: self.last_error.clone(),
            verify_url: self
                .provider_meta
                .get("verify_url")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            verify_reason: self
                .provider_meta
                .get("verify_reason")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            expiry_timestamp: self.expiry_timestamp,
            is_active,
            has_refresh_token: self
                .refresh_token
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()),
            has_api_key,
            has_password: self
                .account_password
                .as_deref()
                .is_some_and(|s| !s.is_empty()),
            has_recovery_email: self
                .recovery_email
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()),
            has_totp: self
                .totp_secret
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()),
            created_at: self.created_at,
            last_refreshed_at: self.last_refreshed_at,
            last_switched_at: self.last_switched_at,
        }
    }
}

/// 账号池列表脱敏公共视图
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountPublicDto {
    pub id: String,
    pub platform: String,
    pub email: String,
    pub display_name: Option<String>,
    pub label: Option<String>,
    pub source: String,
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    #[serde(default)]
    pub provider_meta: std::collections::BTreeMap<String, String>,
    pub plan_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership_expires_at: Option<String>,
    pub quota: Option<AccountQuotaSnapshot>,
    pub bound_node_id: Option<String>,
    pub status: String,
    pub last_error: Option<String>,
    /// 当 status == "verify_required" 时由协议层提取并经 *.google.com 白名单校验的官方验证链接
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_url: Option<String>,
    /// 受限/待验证细分原因码（如 VALIDATION_REQUIRED / REGION_NOT_SUPPORTED / AGE_VERIFICATION）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_reason: Option<String>,
    pub expiry_timestamp: i64,
    pub is_active: bool,
    pub has_refresh_token: bool,
    #[serde(default)]
    pub has_api_key: bool,
    pub has_password: bool,
    pub has_recovery_email: bool,
    pub has_totp: bool,
    #[serde(default = "now_local_fixed")]
    pub created_at: DateTime<FixedOffset>,
    pub last_refreshed_at: Option<DateTime<FixedOffset>>,
    pub last_switched_at: Option<DateTime<FixedOffset>>,
}

/// 按需安全查询的单账号凭据档案（仅经 POST /secrets + Cache-Control: no-store 返回）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSecretsDto {
    pub id: String,
    pub email: String,
    pub api_key: Option<String>,
    pub password: Option<String>,
    pub recovery_email: Option<String>,
    pub totp_secret: Option<String>,
    pub totp_code: Option<String>,
    pub totp_remaining_sec: Option<u32>,
    pub totp_error: Option<String>,
}

/// 供 /api/overview 与 /ws/events 同步推送的轻量化账号池摘要
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountPoolSummaryDto {
    pub total_count: usize,
    pub active_account_id: Option<String>,
    pub active_email: Option<String>,
    pub accounts: Vec<AccountPublicDto>,
}

/// 供多应用账号池与右侧检查器使用的按平台分组摘要
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformPoolSummaryDto {
    pub platform: String,
    pub display_name: String,
    pub seat_id: String,
    pub total_count: usize,
    pub active_account_id: Option<String>,
    pub active_email: Option<String>,
    pub active_auth_mode: Option<String>,
    pub local_detected: bool,
    /// 该平台因触发 429 限流而处于指数退避冷却的剩余秒数（0 表示正常无冷却）
    #[serde(default)]
    pub cooldown_remaining_secs: i64,
    pub accounts: Vec<AccountPublicDto>,
}

/// 持久化整体状态文档（对应 ~/.agent-proxy-hub/state.json）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubStateDocument {
    #[serde(default)]
    pub isolation: IsolationSettings,
    #[serde(default)]
    pub nodes: Vec<ProxyNode>,
    #[serde(default)]
    pub seats: Vec<AppSeat>,
    #[serde(default)]
    pub instances: Vec<ManagedAppInstance>,
    #[serde(default)]
    pub subscriptions: Vec<SubscriptionSource>,
    #[serde(default)]
    pub accounts: Vec<ManagedAccount>,
    #[serde(default)]
    pub custom_pricings: Vec<ModelPricingRule>,
    #[serde(default)]
    pub quota_settings: QuotaBudgetSettings,
    #[serde(default)]
    pub preferences: HubUiPreferences,
    #[serde(default = "default_host_api_port")]
    pub host_api_port: i32,
}

impl Default for HubStateDocument {
    fn default() -> Self {
        Self {
            isolation: IsolationSettings::default(),
            nodes: Vec::new(),
            seats: Vec::new(),
            instances: Vec::new(),
            subscriptions: Vec::new(),
            accounts: Vec::new(),
            custom_pricings: Vec::new(),
            quota_settings: QuotaBudgetSettings::default(),
            preferences: HubUiPreferences::default(),
            host_api_port: default_host_api_port(),
        }
    }
}

impl HubStateDocument {
    /// 收集所有被席位（主线路 / 前置中转 / 备用容灾 / 省流分流）、多开隔离实例与纳管账号引用的节点 ID
    pub fn get_referenced_node_ids(&self) -> HashSet<String> {
        let mut ids = HashSet::new();
        for seat in &self.seats {
            if let Some(id) = seat.bound_node_id.as_deref().filter(|s| !s.trim().is_empty()) {
                ids.insert(id.to_string());
            }
            if let Some(id) = seat.relay_node_id.as_deref().filter(|s| !s.trim().is_empty()) {
                ids.insert(id.to_string());
            }
            if let Some(id) = seat.fallback_node_id.as_deref().filter(|s| !s.trim().is_empty()) {
                ids.insert(id.to_string());
            }
            if let Some(id) = seat.dev_split_node_id.as_deref().filter(|s| !s.trim().is_empty()) {
                ids.insert(id.to_string());
            }
        }
        for inst in &self.instances {
            if !inst.bound_node_id.trim().is_empty() {
                ids.insert(inst.bound_node_id.clone());
            }
            if let Some(id) = inst.relay_node_id.as_deref().filter(|s| !s.trim().is_empty()) {
                ids.insert(id.to_string());
            }
        }
        for acct in &self.accounts {
            if let Some(id) = acct.bound_node_id.as_deref().filter(|s| !s.trim().is_empty()) {
                ids.insert(id.to_string());
            }
        }
        ids
    }
}

/// 批量解析单行预览结果
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchParseItem {
    pub line_number: i32,
    pub raw_line: String,
    pub valid: bool,
    pub is_duplicate: bool,
    pub error_reason: Option<String>,
    pub node: Option<ProxyNode>,
}

/// 批量解析响应
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchParseResult {
    pub total_lines: i32,
    pub valid_count: i32,
    pub duplicate_count: i32,
    pub error_count: i32,
    pub items: Vec<BatchParseItem>,
}

/// 单个 AI 席位的应用配置/启动器接管状态
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatTakeoverStatus {
    #[serde(default)]
    pub seat_id: String,
    #[serde(default)]
    pub is_process_running: bool,
    #[serde(default = "default_true")]
    pub supports_config_takeover: bool,
    #[serde(default)]
    pub is_taken_over: bool,
    #[serde(default)]
    pub mode_summary: String,
    #[serde(default)]
    pub target_path: Option<String>,
    #[serde(default)]
    pub launch_executable: Option<String>,
    #[serde(default)]
    pub status_hint: String,
}

impl Default for SeatTakeoverStatus {
    fn default() -> Self {
        Self {
            seat_id: String::new(),
            is_process_running: false,
            supports_config_takeover: true,
            is_taken_over: false,
            mode_summary: String::new(),
            target_path: None,
            launch_executable: None,
            status_hint: String::new(),
        }
    }
}

/// 经由本地席位监听端口的全链路实流验真结果
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelVerificationResult {
    pub ok: bool,
    pub seat_id: String,
    pub local_port: i32,
    pub exit_ip: String,
    pub latency_ms: Option<i32>,
    pub bytes_tx: i64,
    pub bytes_rx: i64,
    pub ai_reachability: Vec<String>,
    pub message: String,
    pub node: Option<ProxyNode>,
}

/// L2 sing-box 懒加载扩展引擎运行状态
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarEngineStatus {
    pub installed: bool,
    pub running: bool,
    pub binary_path: Option<String>,
    pub version: Option<String>,
    pub binary_sha256: Option<String>,
    pub active_l2_node_count: i32,
    pub bound_interface: Option<String>,
    pub last_error: Option<String>,
}

/// 辅助：返回当前 UTC FixedOffset 时间
pub fn utc_now_fixed() -> DateTime<FixedOffset> {
    Utc::now().fixed_offset()
}
