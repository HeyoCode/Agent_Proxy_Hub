//! Agent Proxy Hub 核心网络层：
//! 物理网卡直绑、防泄露 DNS、环回安全守卫、TLS SNI 嗅探、Trojan/Shadowsocks AEAD、
//! 全协议订阅导入、防漂移同步、sing-box Sidecar 管理、上游拨号与多端口混合入站代理。

pub mod crypto;
pub mod dns;
pub mod health;
pub mod importer;
pub mod mixed_proxy;
pub mod nic;
pub mod purity;
pub mod sidecar;
pub mod sni;
pub mod sync_engine;
pub mod traffic_parser;
pub mod upstream;

pub use crypto::{
    build_trojan_connect_header, compute_sha224_hex, encode_socks_address, evp_bytes_to_key,
    ShadowsocksAeadStream,
};
pub use dns::{build_dns_query, parse_dns_response, CleanDnsResolver, LoopbackSecurityGuard};
pub use health::{
    record_stability_sample, ExitProbeResult, NodeHealthChecker, SeatAuditProbeReport,
    SilentPatrolSummary,
};
pub use importer::{looks_like_clash_yaml, ProxyNodeImporter, SubscriptionFetchResult};
pub use mixed_proxy::{
    is_dev_split_eligible_domain, is_dev_split_eligible_for_seat, node_matches_expected_country,
    rewrite_http_proxy_header, MixedProxyServer,
};
pub use nic::PhysicalNicManager;
pub use purity::{
    compute_timezone_mismatch_hint, is_private_or_loopback, NodePurityAnalyzer, PurityRawSignals,
};
pub use sidecar::{
    build_bridge_config_json, build_bridge_config_json_with_chains, chain_bridge_key,
    extract_from_tar_gz_safe, extract_from_zip_safe, is_loopback_port_available,
    is_modern_singbox_version, is_trusted_singbox_download_url, normalize_safe_ss_plugin,
    SidecarChainSpec, SidecarEphemeralLease, SingBoxSidecarManager, BRIDGE_PORT_BASE,
    EPHEMERAL_BRIDGE_PORT_BASE,
};
pub use sni::{is_fake_ip, is_valid_hostname, try_extract_sni};
pub use sync_engine::{SubscriptionSyncEngine, SyncDiffResult};
pub use traffic_parser::{ParsedTrafficHint, SubscriptionTrafficParser};
pub use upstream::{
    is_forbidden_proxy_target_host, is_forbidden_proxy_target_ip, AsyncStream, BoxedStream,
    UpstreamConnector, LANDING_HOP_ERR_PREFIX, RELAY_HOP_ERR_PREFIX,
};
