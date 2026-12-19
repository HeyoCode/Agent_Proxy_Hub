//! 节点物理直连验真器（NodeHealthChecker）：
//! - 并行测试落地出口 IP 与 Claude / ChatGPT / Antigravity TLS RTT（6s 硬超时）
//! - 后台低并发静默巡检（并发上限 3）
//! - 经由本地席位监听端口 (127.0.0.1:localPort) 发起全链路实流验真，识别 Cloudflare 403/503/cf-mitigated 盾
//! - 启动前出口国家硬门禁校验 (Country Guard)

use aph_core::{
    utc_now_fixed, AppSeat, CountryCheckRecord, HubEventLogger, IsolationSettings,
    ProjectMetadata, ProxyNode, ProxyProtocol, TunnelVerificationResult,
};
use chrono::Local;
use reqwest::header::{SERVER, USER_AGENT};
use reqwest::{Client, Proxy};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use tokio_rustls::TlsConnector;

use crate::upstream::UpstreamConnector;

#[derive(Debug, Clone)]
pub struct ExitProbeResult {
    pub ok: bool,
    pub ip: Option<String>,
    pub loc: Option<String>,
    pub elapsed_ms: i32,
}

#[derive(Debug, Clone)]
pub struct SilentPatrolSummary {
    pub checked_count: i32,
    pub online_count: i32,
    pub offline_count: i32,
}

pub struct NodeHealthChecker {
    connector: Arc<UpstreamConnector>,
    country_history: Mutex<HashMap<String, Vec<CountryCheckRecord>>>,
    tls_config: Arc<ClientConfig>,
}

impl NodeHealthChecker {
    pub fn new(connector: Arc<UpstreamConnector>) -> Self {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_config = ClientConfig::builder()
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Self {
            connector,
            country_history: Mutex::new(HashMap::new()),
            tls_config: Arc::new(tls_config),
        }
    }

    pub fn get_country_check_history(&self, seat_id: &str) -> Vec<CountryCheckRecord> {
        let Ok(guard) = self.country_history.lock() else {
            return Vec::new();
        };
        guard
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(seat_id))
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }

    fn append_country_history(&self, seat_id: &str, record: CountryCheckRecord) {
        let Ok(mut guard) = self.country_history.lock() else {
            return;
        };
        let key = guard
            .keys()
            .find(|k| k.eq_ignore_ascii_case(seat_id))
            .cloned()
            .unwrap_or_else(|| seat_id.to_string());
        let list = guard.entry(key).or_default();
        list.insert(0, record);
        if list.len() > 12 {
            list.truncate(12);
        }
    }

    /// 席位启动前出口国家硬门禁校验 (Country Guard)
    pub async fn check_seat_country_guard(
        &self,
        seat: &AppSeat,
        bound_node: Option<&ProxyNode>,
        settings: &IsolationSettings,
        relay_node: Option<&ProxyNode>,
    ) -> CountryCheckRecord {
        let expected = seat
            .expected_country_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_uppercase());

        if let Some(bn) = bound_node {
            if bn.allow_insecure && !bn.insecure_approved {
                let rec = CountryCheckRecord {
                    timestamp: Local::now().fixed_offset(),
                    seat_id: seat.id.clone(),
                    expected_country: expected,
                    observed_country: None,
                    exit_ip: "—".to_string(),
                    latency_ms: None,
                    passed: false,
                    reason: format!(
                        "出口拦截：{} 声明跳过 TLS 证书校验且尚未获得批准，请先在线路池点击「批准风险」",
                        bn.name
                    ),
                };
                self.append_country_history(&seat.id, rec.clone());
                return rec;
            }
        }

        let has_relay = relay_node
            .zip(bound_node)
            .is_some_and(|(r, b)| r.id != b.id);
        if has_relay {
            if let Some(rn) = relay_node {
                if rn.allow_insecure && !rn.insecure_approved {
                    let rec = CountryCheckRecord {
                        timestamp: Local::now().fixed_offset(),
                        seat_id: seat.id.clone(),
                        expected_country: expected,
                        observed_country: None,
                        exit_ip: "—".to_string(),
                        latency_ms: None,
                        passed: false,
                        reason: format!(
                            "出口拦截：前置中转「{}」声明跳过 TLS 证书校验且尚未获得批准，请先批准风险",
                            rn.name
                        ),
                    };
                    self.append_country_history(&seat.id, rec.clone());
                    return rec;
                }
            }
        }

        if let Some(bn) = bound_node {
            if !settings.enable_ipv6 && UpstreamConnector::is_ipv6_literal(&bn.host) {
                let rec = CountryCheckRecord {
                    timestamp: Local::now().fixed_offset(),
                    seat_id: seat.id.clone(),
                    expected_country: expected,
                    observed_country: None,
                    exit_ip: "—".to_string(),
                    latency_ms: None,
                    passed: false,
                    reason: "出口国家核验失败：IPv6 开关处于关闭状态，无法拨通当前 IPv6 绑定线路"
                        .to_string(),
                };
                self.append_country_history(&seat.id, rec.clone());
                return rec;
            }
        }

        let sw = Instant::now();
        let mut exit_ip: Option<String> = None;
        let mut observed_loc: Option<String> = None;
        let mut latency_ms: Option<i32> = None;

        if seat.enabled && seat.local_port > 0 {
            if let Ok(http) = build_local_seat_client(seat.local_port, has_relay) {
                let (ip, loc, lat) = probe_exit_ip_via_local_proxy(&http, has_relay).await;
                exit_ip = ip;
                observed_loc = loc;
                latency_ms = lat;
            }
        } else if has_relay {
            if let (Some(rn), Some(bn)) = (relay_node, bound_node) {
                let res = self.probe_exit_ip_via_chain(rn, bn, settings).await;
                exit_ip = res.ip;
                observed_loc = res.loc;
                latency_ms = (res.elapsed_ms > 0).then_some(res.elapsed_ms);
            }
        } else if let Some(bn) = bound_node {
            let res = self.probe_exit_ip_via_node(bn, settings).await;
            exit_ip = res.ip;
            observed_loc = res.loc;
            latency_ms = (res.elapsed_ms > 0).then_some(res.elapsed_ms);
        }

        let elapsed = sw.elapsed().as_millis().max(1) as i32;
        let norm_loc = observed_loc
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_uppercase());

        let (passed, reason) = match (exit_ip.as_deref(), norm_loc.as_deref()) {
            (Some(ip), Some(loc)) if !ip.is_empty() => {
                if let Some(ref exp) = expected {
                    if !loc.eq_ignore_ascii_case(exp) {
                        (
                            false,
                            format!(
                                "出口国家门禁阻断：预期 {exp}，实测 {loc}（出口 IP {ip}），已禁止启动防止风控"
                            ),
                        )
                    } else {
                        (
                            true,
                            format!(
                                "出口国家门禁通过：{loc} 符合预期（{ip} · {} ms）",
                                latency_ms.unwrap_or(elapsed)
                            ),
                        )
                    }
                } else {
                    (
                        true,
                        format!(
                            "当前出口地区：{loc}（{ip} · {} ms）",
                            latency_ms.unwrap_or(elapsed)
                        ),
                    )
                }
            }
            _ => (
                false,
                match expected.as_deref() {
                    Some(exp) => format!(
                        "出口国家门禁阻断：无法获取 {} 实时出口地区（预期 {exp}），已拒绝启动以防回退直连",
                        seat.name
                    ),
                    None => format!(
                        "未能识别 {} 出口地区（节点可能离线或无法访问 Cloudflare Trace）",
                        seat.name
                    ),
                },
            ),
        };

        let record = CountryCheckRecord {
            timestamp: Local::now().fixed_offset(),
            seat_id: seat.id.clone(),
            expected_country: expected,
            observed_country: norm_loc,
            exit_ip: exit_ip.unwrap_or_else(|| "—".to_string()),
            latency_ms: Some(latency_ms.unwrap_or(elapsed)),
            passed,
            reason: reason.clone(),
        };

        self.append_country_history(&seat.id, record.clone());
        if passed {
            HubEventLogger::default_logger().info("GUARD", format!("{} {reason}", seat.name));
        } else {
            HubEventLogger::default_logger().warn("GUARD", format!("{} {reason}", seat.name));
        }
        record
    }

    /// 单个节点直连验真（6s 硬超时，并发探测出口 IP 与三大 AI TLS 端点）
    pub async fn verify_node(
        &self,
        node: &mut ProxyNode,
        settings: &IsolationSettings,
    ) -> ProxyNode {
        if node.allow_insecure && !node.insecure_approved {
            node.status = "unverified".to_string();
            node.latency_ms = None;
            node.exit_ip = "—".to_string();
            node.isp_summary =
                "该节点声明跳过 TLS 证书校验，请先点击「批准风险」后再验真或绑定".to_string();
            node.ai_reachability = vec!["待批准风险".to_string()];
            node.last_checked_at = Some(utc_now_fixed());
            return node.clone();
        }

        if !settings.enable_ipv6 && UpstreamConnector::is_ipv6_literal(&node.host) {
            node.status = "offline".to_string();
            node.latency_ms = None;
            node.exit_ip = "—".to_string();
            node.isp_summary = "IPv6 开关已关闭，请开启后验真".to_string();
            node.ai_reachability = vec!["IPv6 已禁用".to_string()];
            node.last_checked_at = Some(utc_now_fixed());
            return node.clone();
        }

        if node.requires_sidecar_engine() {
            if let Some(sidecar) = self.connector.sidecar() {
                if !sidecar.get_status().installed {
                    node.status = "offline".to_string();
                    node.latency_ms = None;
                    node.exit_ip = "—".to_string();
                    node.isp_summary = "需先在「网卡隔离」页一键安装 sing-box 扩展内核".to_string();
                    node.ai_reachability = vec!["缺少扩展内核".to_string()];
                    node.last_checked_at = Some(utc_now_fixed());
                    return node.clone();
                }
            }
        }

        let probe_fut = async {
            let (exit_res, claude_res, gpt_res, agy_res) = tokio::join!(
                self.probe_exit_ip_via_node(node, settings),
                self.probe_tls_endpoint(node, "api.anthropic.com", 443, settings),
                self.probe_tls_endpoint(node, "chatgpt.com", 443, settings),
                self.probe_tls_endpoint(node, "generativelanguage.googleapis.com", 443, settings),
            );
            (exit_res, claude_res, gpt_res, agy_res)
        };

        // 外层兜底超时必须大于内部单次子探测上限（出口最多 ~5.5s、AI 最多 4.8s），
        // 避免某一子探测超时连坐取消已完成的其他探测
        match tokio::time::timeout(Duration::from_millis(8500), probe_fut).await {
            Ok((exit_res, claude_res, gpt_res, agy_res)) => {
                let ai_checks = vec![
                    if claude_res.0 {
                        format!("Claude {}ms", claude_res.1)
                    } else {
                        "Claude ✕".to_string()
                    },
                    if gpt_res.0 {
                        format!("ChatGPT {}ms", gpt_res.1)
                    } else {
                        "ChatGPT ✕".to_string()
                    },
                    if agy_res.0 {
                        format!("AGY {}ms", agy_res.1)
                    } else {
                        "AGY ✕".to_string()
                    },
                ];

                let mut latencies = Vec::new();
                if claude_res.0 {
                    latencies.push(claude_res.1);
                }
                if gpt_res.0 {
                    latencies.push(gpt_res.1);
                }
                if agy_res.0 {
                    latencies.push(agy_res.1);
                }
                if exit_res.ok && exit_res.elapsed_ms > 0 {
                    latencies.push(exit_res.elapsed_ms);
                }

                let valid_exit_ip = exit_res
                    .ip
                    .filter(|ip| crate::purity::NodePurityAnalyzer::is_valid_public_exit_ip(Some(ip)));
                let any_ok = claude_res.0 || gpt_res.0 || agy_res.0 || valid_exit_ip.is_some();
                node.status = if any_ok { "online" } else { "offline" }.to_string();
                let best_lat = latencies.into_iter().min().map(|m| m.max(1));
                node.latency_ms = best_lat;
                record_stability_sample(node, best_lat, any_ok);
                // 仅写入实测公网出口 IP，绝不用中转入口 host 冒充真实落地出口 IP
                node.exit_ip = valid_exit_ip.unwrap_or_else(|| "—".to_string());
                node.isp_summary = build_summary(any_ok, exit_res.loc.as_deref(), Some(node));
                node.ai_reachability = if any_ok {
                    ai_checks
                } else {
                    vec!["连接超时".to_string()]
                };
                node.last_checked_at = Some(utc_now_fixed());
            }
            Err(_) => {
                node.status = "offline".to_string();
                node.latency_ms = None;
                record_stability_sample(node, None, false);
                node.exit_ip = "—".to_string();
                node.isp_summary = build_summary(false, None, Some(node));
                node.ai_reachability = vec!["连接超时".to_string()];
                node.last_checked_at = Some(utc_now_fixed());
            }
        }

        node.clone()
    }

    /// 双跳链式节点验真（12s 硬超时，并发经由前置中转 -> 二级落地探测真实出口 IP 与三大 AI TLS 端点）
    pub async fn verify_node_via_chain(
        &self,
        relay: &ProxyNode,
        landing: &mut ProxyNode,
        settings: &IsolationSettings,
    ) -> ProxyNode {
        if let Err(reason) = ProxyNode::validate_chain_pair(relay, landing) {
            landing.status = "offline".to_string();
            landing.isp_summary = reason;
            landing.ai_reachability = vec!["双跳组合不合法".to_string()];
            landing.last_checked_at = Some(utc_now_fixed());
            return landing.clone();
        }
        if ProxyNode::chain_requires_sidecar(relay, landing) {
            if let Some(sidecar) = self.connector.sidecar() {
                if !sidecar.get_status().installed {
                    landing.status = "offline".to_string();
                    landing.isp_summary = "需先在「网卡隔离」页一键安装 sing-box 扩展内核".to_string();
                    landing.ai_reachability = vec!["缺少扩展内核".to_string()];
                    landing.last_checked_at = Some(utc_now_fixed());
                    return landing.clone();
                }
            }
        }

        let probe_fut = async {
            let (exit_res, claude_res, gpt_res, agy_res) = tokio::join!(
                self.probe_exit_ip_via_chain(relay, landing, settings),
                self.probe_tls_endpoint_via_chain(relay, landing, "api.anthropic.com", 443, settings),
                self.probe_tls_endpoint_via_chain(relay, landing, "chatgpt.com", 443, settings),
                self.probe_tls_endpoint_via_chain(
                    relay,
                    landing,
                    "generativelanguage.googleapis.com",
                    443,
                    settings
                ),
            );
            (exit_res, claude_res, gpt_res, agy_res)
        };

        match tokio::time::timeout(Duration::from_secs(12), probe_fut).await {
            Ok((exit_res, claude_res, gpt_res, agy_res)) => {
                let ai_checks = vec![
                    if claude_res.0 {
                        format!("Claude {}ms", claude_res.1)
                    } else {
                        "Claude ✕".to_string()
                    },
                    if gpt_res.0 {
                        format!("ChatGPT {}ms", gpt_res.1)
                    } else {
                        "ChatGPT ✕".to_string()
                    },
                    if agy_res.0 {
                        format!("AGY {}ms", agy_res.1)
                    } else {
                        "AGY ✕".to_string()
                    },
                ];
                let mut latencies = Vec::new();
                if claude_res.0 {
                    latencies.push(claude_res.1);
                }
                if gpt_res.0 {
                    latencies.push(gpt_res.1);
                }
                if agy_res.0 {
                    latencies.push(agy_res.1);
                }
                if exit_res.ok && exit_res.elapsed_ms > 0 {
                    latencies.push(exit_res.elapsed_ms);
                }
                let valid_exit_ip = exit_res
                    .ip
                    .filter(|ip| crate::purity::NodePurityAnalyzer::is_valid_public_exit_ip(Some(ip)));
                let any_ok = claude_res.0 || gpt_res.0 || agy_res.0 || valid_exit_ip.is_some();
                landing.status = if any_ok { "online" } else { "offline" }.to_string();
                let best_lat = latencies.into_iter().min().map(|m| m.max(1));
                if any_ok && landing.latency_ms.is_none() {
                    landing.latency_ms = best_lat;
                }
                if let Some(ip) = valid_exit_ip {
                    landing.exit_ip = ip;
                } else if !any_ok {
                    landing.exit_ip = "—".to_string();
                }
                landing.isp_summary = if any_ok {
                    format!(
                        "{} · 经中转可达",
                        build_summary(true, exit_res.loc.as_deref(), Some(landing))
                    )
                } else {
                    format!("双跳不可达（{} → {}）", relay.name, landing.name)
                };
                landing.ai_reachability = if any_ok {
                    ai_checks
                } else {
                    vec!["双跳连接超时".to_string()]
                };
                landing.last_checked_at = Some(utc_now_fixed());
            }
            Err(_) => {
                landing.status = "offline".to_string();
                landing.isp_summary = format!("双跳验真超时（{} → {}）", relay.name, landing.name);
                landing.ai_reachability = vec!["双跳连接超时".to_string()];
                landing.last_checked_at = Some(utc_now_fixed());
            }
        }
        landing.clone()
    }

    /// 后台静默低并发巡检（向后兼容包装）
    pub async fn run_silent_patrol(
        self: &Arc<Self>,
        target_nodes: Vec<ProxyNode>,
        settings: &IsolationSettings,
        locked_nic_name: Option<&str>,
    ) -> (SilentPatrolSummary, Vec<ProxyNode>) {
        self.run_silent_patrol_with_relays(
            target_nodes,
            &HashMap::new(),
            settings,
            locked_nic_name,
        )
        .await
    }

    /// 后台静默低并发巡检（并发上限 3；对绑定了前置中转的落地家宽节点在直连失败时自动双跳复核保活，绝不误标 offline）
    pub async fn run_silent_patrol_with_relays(
        self: &Arc<Self>,
        target_nodes: Vec<ProxyNode>,
        relay_by_landing_id: &HashMap<String, ProxyNode>,
        settings: &IsolationSettings,
        locked_nic_name: Option<&str>,
    ) -> (SilentPatrolSummary, Vec<ProxyNode>) {
        let candidates: Vec<ProxyNode> = target_nodes
            .into_iter()
            .filter(|n| {
                n.protocol != ProxyProtocol::DIRECT_PHYSICAL
                    && n.enabled
                    && (!n.allow_insecure || n.insecure_approved)
            })
            .collect();
        if candidates.is_empty() {
            return (
                SilentPatrolSummary {
                    checked_count: 0,
                    online_count: 0,
                    offline_count: 0,
                },
                Vec::new(),
            );
        }

        let l2_targets: Vec<ProxyNode> = candidates
            .iter()
            .filter(|n| n.requires_sidecar_engine())
            .cloned()
            .collect();
        let l2_ids: Vec<String> = l2_targets.iter().map(|n| n.id.clone()).collect();
        let mut sidecar_prepared = false;
        if !l2_targets.is_empty() {
            if let Some(sidecar) = self.connector.sidecar() {
                if sidecar.get_status().installed {
                    sidecar_prepared = sidecar
                        .ensure_ephemeral_nodes_ready(&l2_targets, locked_nic_name, settings, None)
                        .is_ok();
                }
            }
        }

        let gate = Arc::new(Semaphore::new(3));
        let mut handles = Vec::with_capacity(candidates.len());
        for mut node in candidates {
            let checker = Arc::clone(self);
            let sem = Arc::clone(&gate);
            let iso = settings.clone();
            let linked_relay = relay_by_landing_id.get(&node.id).cloned();
            handles.push(tokio::spawn(async move {
                let _permit = sem.acquire_owned().await.ok()?;
                let original_snapshot = node.clone();
                let direct_res = checker.verify_node(&mut node, &iso).await;
                if direct_res.status != "online" {
                    if let Some(ref relay) = linked_relay {
                        // 落地节点直连不通但被活跃双跳席位绑定：走前置中转二次复核，保活家宽在线态与出口 IP
                        let mut chain_target = original_snapshot;
                        let chain_res = checker
                            .verify_node_via_chain(relay, &mut chain_target, &iso)
                            .await;
                        if chain_res.status == "online" {
                            return Some(chain_res);
                        }
                    }
                }
                Some(direct_res)
            }));
        }

        let mut updated = Vec::new();
        let mut online = 0i32;
        let mut offline = 0i32;
        for h in handles {
            if let Ok(Some(n)) = h.await {
                if n.status == "online" {
                    online += 1;
                } else {
                    offline += 1;
                }
                updated.push(n);
            }
        }

        if sidecar_prepared && !l2_ids.is_empty() {
            if let Some(sidecar) = self.connector.sidecar() {
                sidecar.release_ephemeral_nodes(Some(&l2_ids));
            }
        }

        (
            SilentPatrolSummary {
                checked_count: updated.len() as i32,
                online_count: online,
                offline_count: offline,
            },
            updated,
        )
    }

    /// 经由本地席位监听端口 (127.0.0.1:localPort) 发起全链路实流验真
    pub async fn verify_via_local_seat(
        &self,
        seat_id: &str,
        local_port: i32,
        mut bound_node: Option<ProxyNode>,
        settings: &IsolationSettings,
        custom_probe_urls: Option<&[(String, String)]>,
        relay_node: Option<&ProxyNode>,
    ) -> TunnelVerificationResult {
        let has_relay = relay_node
            .zip(bound_node.as_ref())
            .is_some_and(|(r, b)| r.id != b.id);

        if let Some(ref bn) = bound_node {
            if !settings.enable_ipv6 && UpstreamConnector::is_ipv6_literal(&bn.host) {
                return TunnelVerificationResult {
                    ok: false,
                    seat_id: seat_id.to_string(),
                    local_port,
                    exit_ip: "—".to_string(),
                    message: "IPv6 开关已关闭，当前席位绑定的 IPv6 节点无法建立隧道".to_string(),
                    ..TunnelVerificationResult::default()
                };
            }
        }

        let http = match build_local_seat_client(local_port, has_relay) {
            Ok(c) => c,
            Err(e) => {
                return TunnelVerificationResult {
                    ok: false,
                    seat_id: seat_id.to_string(),
                    local_port,
                    exit_ip: "—".to_string(),
                    message: format!("创建本地验真客户端失败: {e}"),
                    ..TunnelVerificationResult::default()
                };
            }
        };

        let total_timeout = Duration::from_millis(if has_relay { 15500 } else { 7500 });
        let mut exit_ip: Option<String> = None;
        let mut loc: Option<String> = None;
        let mut exit_latency: Option<i32> = None;
        let mut ai_checks: Vec<String> = Vec::new();
        let mut latencies: Vec<i32> = Vec::new();

        let _ = tokio::time::timeout(total_timeout, async {
            if let Some(customs) = custom_probe_urls.filter(|c| !c.is_empty()) {
                for (label, url) in customs {
                    let sw = Instant::now();
                    match http.get(url).send().await {
                        Ok(resp) => {
                            let status = resp.status();
                            let body = resp.text().await.unwrap_or_default();
                            let ms = sw.elapsed().as_millis().max(1) as i32;
                            if status.is_success() {
                                latencies.push(ms);
                                ai_checks.push(format!("{label} {ms}ms"));
                                if exit_ip.is_none() && body.contains("ip=") {
                                    let (ip, l) = parse_cf_trace(&body);
                                    exit_ip = ip;
                                    loc = l;
                                }
                            } else {
                                ai_checks.push(format!("{label} HTTP {}", status.as_u16()));
                            }
                        }
                        Err(_) => ai_checks.push(format!("{label} ✕")),
                    }
                }
            } else {
                let (exit_res, claude_res, gpt_res, agy_res) = tokio::join!(
                    probe_exit_ip_via_local_proxy(&http, has_relay),
                    probe_http_head_via_local_proxy(&http, "Claude", "https://api.anthropic.com/", has_relay),
                    probe_http_head_via_local_proxy(&http, "ChatGPT", "https://chatgpt.com/", has_relay),
                    probe_http_head_via_local_proxy(
                        &http,
                        "AGY",
                        "https://generativelanguage.googleapis.com/",
                        has_relay
                    ),
                );
                exit_ip = exit_res.0;
                loc = exit_res.1;
                exit_latency = exit_res.2;
                if let Some(lat) = exit_latency {
                    latencies.push(lat);
                }
                for (label, ok, ms, challenged) in [claude_res, gpt_res, agy_res] {
                    if challenged {
                        ai_checks.push(format!("{label} CF盾"));
                    } else if ok {
                        latencies.push(ms);
                        ai_checks.push(format!("{label} {ms}ms"));
                    } else {
                        ai_checks.push(format!("{label} ✕"));
                    }
                }
            }
        })
        .await;

        let any_ok = !latencies.is_empty() || exit_ip.is_some();
        let best_ms = latencies.into_iter().min().map(|m| m.max(1)).or(exit_latency);
        let final_exit_ip = exit_ip.clone().unwrap_or_else(|| {
            if let Some(ref bn) = bound_node {
                if bn.protocol == ProxyProtocol::DIRECT_PHYSICAL {
                    bn.exit_ip.clone()
                } else {
                    "—".to_string()
                }
            } else {
                "—".to_string()
            }
        });

        if let Some(ref mut bn) = bound_node {
            if !has_relay || any_ok {
                bn.status = if any_ok { "online" } else { "offline" }.to_string();
                if !has_relay {
                    // 单跳验真更新单节点直连延迟与稳定性样本
                    bn.latency_ms = best_ms;
                    record_stability_sample(bn, best_ms, any_ok);
                } else if bn.latency_ms.is_none() {
                    // 双跳总延迟不覆盖原有单节点直连延迟，仅在暂无延迟记录时兜底填充
                    bn.latency_ms = best_ms;
                }
                if bn.protocol != ProxyProtocol::DIRECT_PHYSICAL {
                    bn.exit_ip = final_exit_ip.clone();
                    bn.isp_summary = if has_relay && any_ok {
                        format!(
                            "{} · 经中转可达",
                            build_summary(true, loc.as_deref(), Some(bn))
                        )
                    } else {
                        build_summary(any_ok, loc.as_deref(), Some(bn))
                    };
                } else if let Some(ref ip) = exit_ip {
                    bn.exit_ip = ip.clone();
                    bn.isp_summary = match loc.as_deref() {
                        Some(l) if !l.is_empty() => format!("物理直出 · {l}"),
                        _ => "本机物理出口直绑（未经代理节点）".to_string(),
                    };
                }
                bn.ai_reachability = if any_ok {
                    ai_checks.clone()
                } else {
                    vec!["隧道拦截或超时".to_string()]
                };
                bn.last_checked_at = Some(utc_now_fixed());
            }
        }

        let msg = if has_relay {
            let rn_name = relay_node.map(|r| r.name.as_str()).unwrap_or("中转");
            let bn_name = bound_node
                .as_ref()
                .map(|b| b.name.as_str())
                .unwrap_or("未绑定");
            if any_ok {
                format!(
                    "双跳全链路验真通过（{rn_name} → {bn_name}）：{final_exit_ip} ({} ms · 流量已真实穿过 :{local_port})",
                    best_ms.unwrap_or(1)
                )
            } else {
                format!("端口 :{local_port} 双跳全链路验真失败（{rn_name} → {bn_name}），请检查前置中转与落地节点连通性")
            }
        } else if any_ok {
            format!(
                "全链路验真通过：{final_exit_ip} ({} ms · 流量已真实穿过 :{local_port})",
                best_ms.unwrap_or(1)
            )
        } else {
            format!(
                "端口 :{local_port} 全链路验真失败，{}",
                build_summary(false, None, bound_node.as_ref())
            )
        };

        TunnelVerificationResult {
            ok: any_ok,
            seat_id: seat_id.to_string(),
            local_port,
            exit_ip: final_exit_ip,
            latency_ms: best_ms,
            bytes_tx: 0,
            bytes_rx: 0,
            ai_reachability: ai_checks,
            message: msg,
            node: bound_node.as_ref().map(|b| b.to_redacted_copy()),
        }
    }

    pub async fn probe_exit_ip_via_node(
        &self,
        node: &ProxyNode,
        settings: &IsolationSettings,
    ) -> ExitProbeResult {
        if node.allow_insecure && !node.insecure_approved {
            return ExitProbeResult {
                ok: false,
                ip: None,
                loc: None,
                elapsed_ms: 0,
            };
        }
        // 优先走域名 cloudflare.com/cdn-cgi/trace（规避部分中转封禁裸 IP 1.1.1.1），超时控制在 3s
        let cf_domain = self
            .probe_cloudflare_trace_target(node, "cloudflare.com", Duration::from_millis(3000), settings)
            .await;
        if cf_domain.ip.is_some() {
            return cf_domain;
        }
        // 主源未命中时并发回退 api.ipify.org 与 1.1.1.1（总耗时不超过 ~2.4s，绝不撑爆外层验真超时）
        let (ipify, cf_ip) = tokio::join!(
            self.probe_ipify(node, settings),
            self.probe_cloudflare_trace_target(node, "1.1.1.1", Duration::from_millis(2400), settings),
        );
        if cf_ip.ip.is_some() {
            return cf_ip;
        }
        if ipify.ip.is_some() {
            return ipify;
        }
        ExitProbeResult {
            ok: false,
            ip: None,
            loc: None,
            elapsed_ms: 0,
        }
    }

    pub async fn probe_exit_ip_via_chain(
        &self,
        relay: &ProxyNode,
        landing: &ProxyNode,
        settings: &IsolationSettings,
    ) -> ExitProbeResult {
        let sw = Instant::now();
        let cf = tokio::time::timeout(Duration::from_secs(7), async {
            let stream = self
                .connector
                .connect_chain(Some(relay), landing, "cloudflare.com", 443, settings)
                .await
                .ok()?;
            self.fetch_cf_trace_over_stream(stream, "cloudflare.com", sw)
                .await
        })
        .await
        .ok()
        .flatten();
        if let Some(res) = cf {
            if res.ip.is_some() {
                return res;
            }
        }

        let sw2 = Instant::now();
        let ipify = tokio::time::timeout(Duration::from_secs(8), async {
            let stream = self
                .connector
                .connect_chain(Some(relay), landing, "api.ipify.org", 443, settings)
                .await
                .ok()?;
            let connector = TlsConnector::from(Arc::clone(&self.tls_config));
            let server_name = ServerName::try_from("api.ipify.org".to_string()).ok()?;
            let mut tls = connector.connect(server_name, stream).await.ok()?;
            let req = format!(
                "GET / HTTP/1.1\r\nHost: api.ipify.org\r\nConnection: close\r\nUser-Agent: AgentProxyHub/{}\r\n\r\n",
                ProjectMetadata::VERSION
            );
            tls.write_all(req.as_bytes()).await.ok()?;
            tls.flush().await.ok()?;
            let raw = read_bounded_text(&mut tls, 8192).await;
            let body = raw.split("\r\n\r\n").nth(1).unwrap_or("").trim();
            let valid = body.parse::<IpAddr>().ok().map(|a| a.to_string());
            let ms = sw2.elapsed().as_millis().max(1) as i32;
            Some(ExitProbeResult {
                ok: valid.is_some(),
                ip: valid,
                loc: None,
                elapsed_ms: ms,
            })
        })
        .await
        .ok()
        .flatten();
        if let Some(res) = ipify {
            if res.ip.is_some() {
                return res;
            }
        }

        ExitProbeResult {
            ok: false,
            ip: None,
            loc: None,
            elapsed_ms: 0,
        }
    }

    async fn probe_tls_endpoint_via_chain(
        &self,
        relay: &ProxyNode,
        landing: &ProxyNode,
        host: &str,
        port: u16,
        settings: &IsolationSettings,
    ) -> (bool, i32) {
        let sw = Instant::now();
        let res = tokio::time::timeout(Duration::from_secs(9), async {
            let stream = self
                .connector
                .connect_chain(Some(relay), landing, host, port, settings)
                .await
                .ok()?;
            let connector = TlsConnector::from(Arc::clone(&self.tls_config));
            let server_name = ServerName::try_from(host.to_string()).ok()?;
            let _tls = connector.connect(server_name, stream).await.ok()?;
            Some((true, sw.elapsed().as_millis().max(1) as i32))
        })
        .await;
        res.ok().flatten().unwrap_or((false, 0))
    }

    async fn probe_cloudflare_trace_target(
        &self,
        node: &ProxyNode,
        target_host: &str,
        budget: Duration,
        settings: &IsolationSettings,
    ) -> ExitProbeResult {
        let sw = Instant::now();
        let res = tokio::time::timeout(budget, async {
            let stream = self
                .connector
                .connect_via_node(node, target_host, 443, settings)
                .await
                .ok()?;
            self.fetch_cf_trace_over_stream(stream, target_host, sw).await
        })
        .await;
        res.ok().flatten().unwrap_or(ExitProbeResult {
            ok: false,
            ip: None,
            loc: None,
            elapsed_ms: 0,
        })
    }

    async fn fetch_cf_trace_over_stream(
        &self,
        stream: crate::upstream::BoxedStream,
        host_header: &str,
        sw: Instant,
    ) -> Option<ExitProbeResult> {
        let connector = TlsConnector::from(Arc::clone(&self.tls_config));
        let server_name = ServerName::try_from("cloudflare.com".to_string()).ok()?;
        let mut tls = connector.connect(server_name, stream).await.ok()?;
        let req = format!(
            "GET /cdn-cgi/trace HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\nUser-Agent: AgentProxyHub/{}\r\n\r\n",
            ProjectMetadata::VERSION
        );
        tls.write_all(req.as_bytes()).await.ok()?;
        tls.flush().await.ok()?;
        let body = read_bounded_text(&mut tls, 32768).await;
        let ms = sw.elapsed().as_millis().max(1) as i32;
        let (ip, loc) = parse_cf_trace(&body);
        Some(ExitProbeResult {
            ok: ip.is_some(),
            ip,
            loc,
            elapsed_ms: ms,
        })
    }

    async fn probe_ipify(
        &self,
        node: &ProxyNode,
        settings: &IsolationSettings,
    ) -> ExitProbeResult {
        let sw = Instant::now();
        let res = tokio::time::timeout(Duration::from_millis(2400), async {
            let stream = self
                .connector
                .connect_via_node(node, "api.ipify.org", 443, settings)
                .await
                .ok()?;
            let connector = TlsConnector::from(Arc::clone(&self.tls_config));
            let server_name = ServerName::try_from("api.ipify.org".to_string()).ok()?;
            let mut tls = connector.connect(server_name, stream).await.ok()?;
            let req = format!(
                "GET / HTTP/1.1\r\nHost: api.ipify.org\r\nConnection: close\r\nUser-Agent: AgentProxyHub/{}\r\n\r\n",
                ProjectMetadata::VERSION
            );
            tls.write_all(req.as_bytes()).await.ok()?;
            tls.flush().await.ok()?;
            let body = read_bounded_text(&mut tls, 16384).await;
            let ms = sw.elapsed().as_millis().max(1) as i32;
            let ip = body
                .split_once("\r\n\r\n")
                .map(|(_, b)| b.trim().to_string())
                .filter(|s| s.parse::<IpAddr>().is_ok());
            Some(ExitProbeResult {
                ok: ip.is_some(),
                ip,
                loc: None,
                elapsed_ms: ms,
            })
        })
        .await;
        res.ok().flatten().unwrap_or(ExitProbeResult {
            ok: false,
            ip: None,
            loc: None,
            elapsed_ms: 0,
        })
    }

    async fn probe_tls_endpoint(
        &self,
        node: &ProxyNode,
        host: &str,
        port: u16,
        settings: &IsolationSettings,
    ) -> (bool, i32) {
        let sw = Instant::now();
        let res = tokio::time::timeout(Duration::from_millis(4800), async {
            let stream = self
                .connector
                .connect_via_node(node, host, port, settings)
                .await
                .ok()?;
            let connector = TlsConnector::from(Arc::clone(&self.tls_config));
            let server_name = ServerName::try_from(host.to_string()).ok()?;
            let _tls = connector.connect(server_name, stream).await.ok()?;
            Some((true, sw.elapsed().as_millis().max(1) as i32))
        })
        .await;
        res.ok().flatten().unwrap_or((false, 0))
    }
}

fn build_local_seat_client(local_port: i32, has_relay: bool) -> Result<Client, String> {
    let proxy = Proxy::all(format!("http://127.0.0.1:{local_port}"))
        .map_err(|e| format!("代理 URL 无效: {e}"))?;
    Client::builder()
        .proxy(proxy)
        .connect_timeout(Duration::from_secs(if has_relay { 10 } else { 5 }))
        .timeout(Duration::from_secs(if has_relay { 14 } else { 8 }))
        .pool_max_idle_per_host(0)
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
        .map_err(|e| e.to_string())
}

async fn probe_exit_ip_via_local_proxy(
    http: &Client,
    has_relay: bool,
) -> (Option<String>, Option<String>, Option<i32>) {
    let cf_timeout = Duration::from_millis(if has_relay { 7000 } else { 3200 });
    let ipify_timeout = Duration::from_millis(if has_relay { 6000 } else { 2800 });

    let sw = Instant::now();
    if let Ok(Ok(resp)) = tokio::time::timeout(
        cf_timeout,
        http.get("https://cloudflare.com/cdn-cgi/trace").send(),
    )
    .await
    {
        if let Ok(body) = resp.text().await {
            let (ip, loc) = parse_cf_trace(&body);
            if ip.is_some() {
                return (ip, loc, Some(sw.elapsed().as_millis().max(1) as i32));
            }
        }
    }

    let sw2 = Instant::now();
    if let Ok(Ok(resp)) = tokio::time::timeout(
        ipify_timeout,
        http.get("https://api.ipify.org").send(),
    )
    .await
    {
        if let Ok(raw) = resp.text().await {
            let trimmed = raw.trim().to_string();
            if trimmed.parse::<IpAddr>().is_ok() {
                return (Some(trimmed), None, Some(sw2.elapsed().as_millis().max(1) as i32));
            }
        }
    }

    (None, None, None)
}

async fn probe_http_head_via_local_proxy(
    http: &Client,
    label: &str,
    url: &str,
    has_relay: bool,
) -> (String, bool, i32, bool) {
    let sw = Instant::now();
    let head_timeout = Duration::from_millis(if has_relay { 7500 } else { 4000 });
    let res = tokio::time::timeout(head_timeout, http.head(url).send()).await;
    match res {
        Ok(Ok(resp)) => {
            let ms = sw.elapsed().as_millis().max(1) as i32;
            let status = resp.status().as_u16();
            let has_cf_mit = resp
                .headers()
                .get_all("cf-mitigated")
                .iter()
                .any(|v| v.to_str().unwrap_or("").to_lowercase().contains("challenge"));
            let is_cf_server = resp
                .headers()
                .get(SERVER)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| s.to_lowercase().contains("cloudflare"));
            let challenged = has_cf_mit || (is_cf_server && (status == 403 || status == 503));
            if challenged {
                (label.to_string(), false, ms, true)
            } else {
                (label.to_string(), true, ms, false)
            }
        }
        _ => (label.to_string(), false, 0, false),
    }
}

pub fn parse_cf_trace(body: &str) -> (Option<String>, Option<String>) {
    let mut ip = None;
    let mut loc = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(v) = trimmed.strip_prefix("ip=") {
            let clean = v.trim();
            if !clean.is_empty() {
                ip = Some(clean.to_string());
            }
        } else if let Some(v) = trimmed.strip_prefix("loc=") {
            let clean = v.trim();
            if !clean.is_empty() {
                loc = Some(clean.to_string());
            }
        }
    }
    (ip, loc)
}

async fn read_bounded_text<R: tokio::io::AsyncRead + Unpin>(
    stream: &mut R,
    max_bytes: usize,
) -> String {
    let mut out = Vec::with_capacity(max_bytes.min(4096));
    let mut buf = vec![0u8; 4096];
    while out.len() < max_bytes {
        let to_read = buf.len().min(max_bytes - out.len());
        match stream.read(&mut buf[..to_read]).await {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 席位级一键防泄露体检探测结果（出口 Trace + AI 平台 CF 挑战 + 递归 DNS 出口）
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatAuditProbeReport {
    pub exit_ip: Option<String>,
    pub exit_loc: Option<String>,
    pub exit_colo: Option<String>,
    pub dns_resolver_ip: Option<String>,
    pub dns_resolver_geo: Option<String>,
    pub dns_leak_suspected: bool,
    pub ai_checks: Vec<String>,
    pub cf_challenged: bool,
}

impl NodeHealthChecker {
    /// 经席位本地独立代理执行 AI 端点 + ChatGPT Trace + 远端递归 DNS 出口防泄露实测（按双跳状态自动放宽超时预算）
    pub async fn probe_seat_dns_and_ai_audit(
        local_port: u16,
        has_relay: bool,
    ) -> SeatAuditProbeReport {
        let mut report = SeatAuditProbeReport::default();
        let proxy_url = format!("http://127.0.0.1:{local_port}");
        let Ok(proxy) = reqwest::Proxy::all(&proxy_url) else {
            return report;
        };
        let Ok(http) = reqwest::Client::builder()
            .proxy(proxy)
            .connect_timeout(Duration::from_secs(if has_relay { 9 } else { 5 }))
            .timeout(Duration::from_secs(if has_relay { 12 } else { 7 }))
            .user_agent(format!("AgentProxyHub/{}", ProjectMetadata::VERSION))
            .build()
        else {
            return report;
        };

        let single_req_timeout = Duration::from_secs(if has_relay { 8 } else { 5 });
        let (trace_res, edns_res, claude_res, gpt_res, agy_res) = tokio::join!(
            async {
                match tokio::time::timeout(
                    single_req_timeout,
                    http.get("https://chatgpt.com/cdn-cgi/trace").send(),
                )
                .await
                {
                    Ok(Ok(resp)) => resp.text().await.ok(),
                    _ => None,
                }
            },
            async {
                match tokio::time::timeout(
                    single_req_timeout,
                    http.get("https://edns.ip-api.com/json").send(),
                )
                .await
                {
                    Ok(Ok(resp)) if resp.status().is_success() => {
                        resp.json::<serde_json::Value>().await.ok()
                    }
                    _ => None,
                }
            },
            probe_http_head_via_local_proxy(&http, "Claude", "https://api.anthropic.com/", has_relay),
            probe_http_head_via_local_proxy(&http, "ChatGPT", "https://chatgpt.com/", has_relay),
            probe_http_head_via_local_proxy(
                &http,
                "AGY",
                "https://generativelanguage.googleapis.com/",
                has_relay
            ),
        );

        if let Some(body) = trace_res {
            let (ip, loc) = parse_cf_trace(&body);
            report.exit_ip = ip;
            report.exit_loc = loc;
            for line in body.lines() {
                if let Some(c) = line.trim().strip_prefix("colo=") {
                    if !c.trim().is_empty() {
                        report.exit_colo = Some(c.trim().to_string());
                    }
                }
            }
        }

        if let Some(edns) = edns_res {
            if let Some(dns_obj) = edns.get("dns") {
                report.dns_resolver_ip = dns_obj
                    .get("ip")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                report.dns_resolver_geo = dns_obj
                    .get("geo")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
            }
            if let (Some(loc), Some(geo)) = (
                report.exit_loc.as_deref(),
                report.dns_resolver_geo.as_deref(),
            ) {
                let geo_lower = geo.to_ascii_lowercase();
                if !loc.eq_ignore_ascii_case("CN")
                    && (geo_lower.starts_with("china") || geo_lower.contains("china -"))
                {
                    report.dns_leak_suspected = true;
                }
            }
        }

        for (label, ok, ms, challenged) in [claude_res, gpt_res, agy_res] {
            if challenged {
                report.cf_challenged = true;
                report.ai_checks.push(format!("{label} CF盾"));
            } else if ok {
                report.ai_checks.push(format!("{label} {ms}ms"));
            } else {
                report.ai_checks.push(format!("{label} ✕"));
            }
        }

        report
    }
}

/// 维护最近 10 次健康探测历史样本，实时计算链路抖动 (Jitter) 与近期丢包/失败率 (%)
pub fn record_stability_sample(node: &mut ProxyNode, latency_ms: Option<i32>, ok: bool) {
    let sample = if ok {
        latency_ms.unwrap_or(1).max(1)
    } else {
        -1
    };
    node.recent_latencies_ms.push(sample);
    if node.recent_latencies_ms.len() > 10 {
        let excess = node.recent_latencies_ms.len() - 10;
        node.recent_latencies_ms.drain(0..excess);
    }
    let total = node.recent_latencies_ms.len();
    if total == 0 {
        node.loss_rate_pct = None;
        node.jitter_ms = None;
        return;
    }
    let failed = node.recent_latencies_ms.iter().filter(|&&v| v <= 0).count();
    let loss = ((failed as f64 / total as f64) * 1000.0).round() / 10.0;
    node.loss_rate_pct = Some(loss);

    let ok_vals: Vec<i32> = node
        .recent_latencies_ms
        .iter()
        .copied()
        .filter(|&v| v > 0)
        .collect();
    if ok_vals.len() >= 2 {
        let mean = ok_vals.iter().map(|&v| v as f64).sum::<f64>() / ok_vals.len() as f64;
        let mut devs: Vec<f64> = ok_vals.iter().map(|&v| (v as f64 - mean).abs()).collect();
        devs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx = ((devs.len() as f64 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(devs.len() - 1);
        node.jitter_ms = Some(devs[idx].round() as i32);
    }
}

fn build_summary(any_ok: bool, loc: Option<&str>, node: Option<&ProxyNode>) -> String {
    if any_ok {
        return match loc.filter(|s| !s.is_empty()) {
            Some(l) => format!("出口地区 {l} · 物理直出已验证"),
            None => "物理直出连通".to_string(),
        };
    }
    if let Some(n) = node {
        if n.protocol == ProxyProtocol::SOCKS5 && matches!(n.port, 80 | 8080 | 3128) {
            return format!(
                "连接失败（端口 :{} 若为 HTTP 代理请改选 HTTP 协议）",
                n.port
            );
        }
    }
    "连接失败 / 超时".to_string()
}
