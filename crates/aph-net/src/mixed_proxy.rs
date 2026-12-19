//! 多端口混合入站代理引擎（MixedProxyServer）：
//! - 每个启用席位独占监听 127.0.0.1（Windows SO_EXCLUSIVEADDRUSE；开启 IPv6 时同步监听 [::1]）
//! - 首字节自动识别 SOCKS5 / SOCKS4 / HTTP CONNECT / 明文 HTTP
//! - Clash Fake-IP (198.18.0.0/15) 多包 TLS ClientHello SNI 域名还原
//! - 严格 Fail-Close 防串 IP 熔断锁、未批准 allowInsecure 阻断、显式备用 + 同组自动容灾
//! - 实时记录上下行字节、每秒速率、并发连接、SNI 还原计数、熔断拦截计数及近期 20 条审计摘要

use aph_core::{
    AppSeat, HubEventLogger, IsolationSettings, ProxyNode, ProxyProtocol, RecentConnectionEntry,
    SeatTrafficSnapshot,
};
use chrono::Local;
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::sidecar::SidecarChainSpec;
use crate::sni::{is_fake_ip, try_extract_sni};
use crate::upstream::{
    is_forbidden_proxy_target_host, BoxedStream, UpstreamConnector, RELAY_HOP_ERR_PREFIX,
};

/// 单席位最大并发入站代理连接上限（防止突发连接风暴耗尽本地句柄）
const MAX_CONCURRENT_CONNECTIONS_PER_SEAT: usize = 512;

struct SeatListenerState {
    seat: RwLock<AppSeat>,
    bound_config_port: Mutex<i32>,
    bound_actual_port: AtomicI64,
    bound_ipv6: Mutex<bool>,
    cancel_token: Mutex<Option<CancellationToken>>,
    active_connections: AtomicI64,
    total_connections: AtomicI64,
    bytes_tx: AtomicI64,
    bytes_rx: AtomicI64,
    last_sample_tx: AtomicI64,
    last_sample_rx: AtomicI64,
    last_sample_ms: AtomicU64,
    bytes_tx_per_sec: AtomicI64,
    bytes_rx_per_sec: AtomicI64,
    sni_recovered_count: AtomicI64,
    kill_switch_blocked_count: AtomicI64,
    ipv6_blocked_count: AtomicI64,
    last_effective_node_name: RwLock<Option<String>>,
    recent_connections: Mutex<VecDeque<RecentConnectionEntry>>,
    conn_semaphore: Arc<Semaphore>,
}

impl SeatListenerState {
    fn new(seat: AppSeat, start_epoch: Instant) -> Self {
        Self {
            seat: RwLock::new(seat),
            bound_config_port: Mutex::new(-1),
            bound_actual_port: AtomicI64::new(-1),
            bound_ipv6: Mutex::new(false),
            cancel_token: Mutex::new(None),
            active_connections: AtomicI64::new(0),
            total_connections: AtomicI64::new(0),
            bytes_tx: AtomicI64::new(0),
            bytes_rx: AtomicI64::new(0),
            last_sample_tx: AtomicI64::new(0),
            last_sample_rx: AtomicI64::new(0),
            last_sample_ms: AtomicU64::new(start_epoch.elapsed().as_millis() as u64),
            bytes_tx_per_sec: AtomicI64::new(0),
            bytes_rx_per_sec: AtomicI64::new(0),
            sni_recovered_count: AtomicI64::new(0),
            kill_switch_blocked_count: AtomicI64::new(0),
            ipv6_blocked_count: AtomicI64::new(0),
            last_effective_node_name: RwLock::new(None),
            recent_connections: Mutex::new(VecDeque::with_capacity(20)),
            conn_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS_PER_SEAT)),
        }
    }

    fn record_connection(
        &self,
        target_host: String,
        target_port: u16,
        sni_recovered: bool,
        route_summary: String,
        bytes_tx: i64,
        bytes_rx: i64,
        duration_ms: i64,
        outcome: &str,
    ) {
        let seat_id = self.seat.read().map(|s| s.id.clone()).unwrap_or_default();
        let entry = RecentConnectionEntry {
            timestamp: Local::now().fixed_offset(),
            seat_id,
            target_host,
            target_port: target_port as i32,
            sni_recovered,
            route_summary,
            bytes_tx,
            bytes_rx,
            duration_ms: duration_ms.max(0),
            outcome: outcome.to_string(),
        };
        if let Ok(mut q) = self.recent_connections.lock() {
            q.push_front(entry);
            while q.len() > 20 {
                q.pop_back();
            }
        }
    }
}

struct SharedConfig {
    nodes: Vec<ProxyNode>,
    isolation: IsolationSettings,
}

pub struct MixedProxyServer {
    connector: Arc<UpstreamConnector>,
    config: Arc<RwLock<SharedConfig>>,
    seats: Mutex<HashMap<String, Arc<SeatListenerState>>>,
    start_epoch: Instant,
    master_cancel: CancellationToken,
}

impl MixedProxyServer {
    pub fn new(connector: Arc<UpstreamConnector>) -> Arc<Self> {
        let server = Arc::new(Self {
            connector,
            config: Arc::new(RwLock::new(SharedConfig {
                nodes: Vec::new(),
                isolation: IsolationSettings::default(),
            })),
            seats: Mutex::new(HashMap::new()),
            start_epoch: Instant::now(),
            master_cancel: CancellationToken::new(),
        });

        // 若处于 Tokio 运行时内，自动启动每秒吞吐率采样循环
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let weak = Arc::downgrade(&server);
            let cancel = server.master_cancel.clone();
            handle.spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(1));
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            if let Some(srv) = weak.upgrade() {
                                srv.sample_throughput_rates();
                            } else {
                                break;
                            }
                        }
                    }
                }
            });
        }

        server
    }

    /// 同步全量席位监听拓扑与 L2 sing-box 懒加载节点集合
    pub fn update_topology(
        self: &Arc<Self>,
        seats: &[AppSeat],
        nodes: &[ProxyNode],
        isolation: &IsolationSettings,
    ) {
        if let Err(err) = self.update_topology_checked(seats, nodes, isolation) {
            HubEventLogger::default_logger().error("ENGINE", err);
        }
    }

    /// 同步席位监听与常驻 sing-box 拓扑（含单跳 L2 与原生 detour 双跳链），并返回引擎同步结果供控制面透传提示
    pub fn update_topology_checked(
        self: &Arc<Self>,
        seats: &[AppSeat],
        nodes: &[ProxyNode],
        isolation: &IsolationSettings,
    ) -> Result<(), String> {
        let ipv6_changed = {
            let mut cfg = self.config.write().unwrap();
            let changed = cfg.isolation.enable_ipv6 != isolation.enable_ipv6;
            cfg.nodes = nodes.to_vec();
            cfg.isolation = isolation.clone();
            changed
        };

        let mut map = self.seats.lock().unwrap();
        let target_ids: HashSet<&str> = seats.iter().map(|s| s.id.as_str()).collect();
        let to_remove: Vec<String> = map
            .keys()
            .filter(|id| !target_ids.contains(id.as_str()))
            .cloned()
            .collect();
        for id in to_remove {
            if let Some(st) = map.remove(&id) {
                stop_listener(&st);
            }
        }

        for seat in seats {
            let st = map
                .entry(seat.id.clone())
                .or_insert_with(|| Arc::new(SeatListenerState::new(seat.clone(), self.start_epoch)))
                .clone();

            let port_changed = *st.bound_config_port.lock().unwrap() != seat.local_port;
            let v6_mismatch = *st.bound_ipv6.lock().unwrap() != isolation.enable_ipv6;
            let is_running = st.cancel_token.lock().unwrap().is_some();
            let route_changed = {
                let mut prev = st.seat.write().unwrap();
                let changed = prev.bound_node_id != seat.bound_node_id
                    || prev.relay_node_id != seat.relay_node_id
                    || prev.fallback_node_id != seat.fallback_node_id
                    || prev.dev_split_node_id != seat.dev_split_node_id;
                *prev = seat.clone();
                changed
            };
            if route_changed {
                // 路由配置变更时立即清空历史生效名缓存，避免前端将旧双跳名误报为「容灾切换」
                *st.last_effective_node_name.write().unwrap() = None;
            }

            if !seat.enabled || seat.local_port < 0 {
                stop_listener(&st);
            } else if !is_running || port_changed || v6_mismatch || ipv6_changed {
                stop_listener(&st);
                self.start_listener(&st, seat, isolation.enable_ipv6);
            }
        }
        drop(map);

        // 懒加载同步常驻平面 sing-box 扩展引擎（单跳 L2 节点 + 原生 detour 双跳链全量预热）
        if let Some(sidecar) = self.connector.sidecar() {
            let node_by_id: HashMap<&str, &ProxyNode> =
                nodes.iter().map(|n| (n.id.as_str(), n)).collect();
            let mut needed_single_ids: HashSet<String> = HashSet::new();
            let mut needed_chains: HashMap<String, SidecarChainSpec> = HashMap::new();

            for s in seats.iter().filter(|s| s.enabled) {
                let bound = s
                    .bound_node_id
                    .as_deref()
                    .filter(|x| !x.trim().is_empty())
                    .and_then(|id| node_by_id.get(id).copied())
                    .filter(|n| n.enabled);
                let relay = s
                    .relay_node_id
                    .as_deref()
                    .filter(|x| !x.trim().is_empty())
                    .and_then(|id| node_by_id.get(id).copied())
                    .filter(|n| n.enabled);
                let fallback = s
                    .fallback_node_id
                    .as_deref()
                    .filter(|x| !x.trim().is_empty())
                    .and_then(|id| node_by_id.get(id).copied())
                    .filter(|n| n.enabled);
                let dev_split = s
                    .dev_split_node_id
                    .as_deref()
                    .filter(|x| !x.trim().is_empty())
                    .and_then(|id| node_by_id.get(id).copied())
                    .filter(|n| n.enabled);

                // 省流分流节点恒走单跳（哪怕与前置中转是同一 L2 节点，也需要单跳入站端口）
                if let Some(ds) = dev_split {
                    if ds.requires_sidecar_engine() {
                        needed_single_ids.insert(ds.id.clone());
                    }
                }

                // 处理主线、显式备用与同组容灾（含 L1/L2 -> L2 原生 detour 链式预热）
                let mut route_targets: Vec<&ProxyNode> = Vec::new();
                if let Some(b) = bound {
                    route_targets.push(b);
                }
                if let Some(fb) = fallback {
                    route_targets.push(fb);
                }
                if s.allow_same_group_failover {
                    if let Some(b) = bound {
                        let mut added_group = 0usize;
                        for cand in nodes {
                            if added_group >= 2 {
                                break;
                            }
                            if cand.enabled
                                && cand.group == b.group
                                && cand.id != b.id
                                && cand.status != "offline"
                                && relay.is_none_or(|r| r.id != cand.id)
                                && s.expected_country_code
                                    .as_deref()
                                    .is_none_or(|cc| node_matches_expected_country(cand, cc))
                                && !route_targets.iter().any(|x| x.id == cand.id)
                            {
                                route_targets.push(cand);
                                added_group += 1;
                            }
                        }
                    }
                }

                for target in route_targets {
                    if let Some(r) = relay {
                        if r.id != target.id && ProxyNode::validate_chain_pair(r, target).is_ok() {
                            if target.requires_sidecar_engine() {
                                let spec = SidecarChainSpec {
                                    relay: r.clone(),
                                    landing: target.clone(),
                                };
                                needed_chains.entry(spec.key()).or_insert(spec);
                            } else if r.requires_sidecar_engine() {
                                needed_single_ids.insert(r.id.clone());
                            }
                            continue;
                        }
                    }
                    if target.requires_sidecar_engine() {
                        needed_single_ids.insert(target.id.clone());
                    }
                }
            }

            let needed_l2: Vec<ProxyNode> = nodes
                .iter()
                .filter(|n| {
                    n.enabled
                        && n.requires_sidecar_engine()
                        && needed_single_ids.contains(&n.id)
                })
                .cloned()
                .collect();
            let chain_list: Vec<SidecarChainSpec> = needed_chains.into_values().collect();
            let bound_nic = self
                .connector
                .nic_manager()
                .get_locked_adapter()
                .map(|a| a.name);
            return sidecar.ensure_topology_ready(
                &needed_l2,
                &chain_list,
                bound_nic.as_deref(),
                isolation,
            );
        }
        Ok(())
    }

    pub fn get_bound_port(&self, seat_id: &str) -> Option<i32> {
        let map = self.seats.lock().ok()?;
        let st = map.get(seat_id)?;
        let p = st.bound_actual_port.load(Ordering::Relaxed);
        (p > 0).then_some(p as i32)
    }

    pub fn get_traffic_snapshots(&self) -> Vec<SeatTrafficSnapshot> {
        let nodes = self.config.read().map(|c| c.nodes.clone()).unwrap_or_default();
        let seat_states: Vec<Arc<SeatListenerState>> = self
            .seats
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();

        let mut result = Vec::with_capacity(seat_states.len());
        for st in seat_states {
            let seat = st.seat.read().unwrap().clone();
            let bound = seat
                .bound_node_id
                .as_deref()
                .and_then(|bid| nodes.iter().find(|n| n.id == bid));
            let actual_port = st.bound_actual_port.load(Ordering::Relaxed);
            let local_port = if actual_port > 0 {
                actual_port as i32
            } else {
                seat.local_port
            };
            result.push(SeatTrafficSnapshot {
                seat_id: seat.id,
                app_name: seat.name,
                local_port,
                bound_node_name: bound
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| "未绑定线路".to_string()),
                effective_node_name: st.last_effective_node_name.read().unwrap().clone(),
                exit_ip: bound
                    .map(|n| n.exit_ip.clone())
                    .unwrap_or_else(|| "—".to_string()),
                active_connections: st.active_connections.load(Ordering::Relaxed),
                total_connections: st.total_connections.load(Ordering::Relaxed),
                bytes_tx: st.bytes_tx.load(Ordering::Relaxed),
                bytes_rx: st.bytes_rx.load(Ordering::Relaxed),
                bytes_tx_per_sec: st.bytes_tx_per_sec.load(Ordering::Relaxed),
                bytes_rx_per_sec: st.bytes_rx_per_sec.load(Ordering::Relaxed),
                sni_recovered_count: st.sni_recovered_count.load(Ordering::Relaxed),
                kill_switch_blocked_count: st.kill_switch_blocked_count.load(Ordering::Relaxed),
                ipv6_blocked_count: st.ipv6_blocked_count.load(Ordering::Relaxed),
            });
        }
        result.sort_by_key(|s| s.local_port);
        result
    }

    pub fn get_recent_connections(
        &self,
        seat_id: Option<&str>,
        limit: usize,
    ) -> Vec<RecentConnectionEntry> {
        let cap = limit.clamp(1, 50);
        let seat_states: Vec<Arc<SeatListenerState>> = self
            .seats
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();

        let mut items = Vec::new();
        for st in seat_states {
            let sid = st.seat.read().unwrap().id.clone();
            if let Some(filter_id) = seat_id.map(str::trim).filter(|s| !s.is_empty()) {
                if !sid.eq_ignore_ascii_case(filter_id) {
                    continue;
                }
            }
            if let Ok(q) = st.recent_connections.lock() {
                items.extend(q.iter().cloned());
            }
        }
        items.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        items.truncate(cap);
        items
    }

    /// 采样每个席位的实时上下行吞吐（字节/秒）
    pub fn sample_throughput_rates(&self) {
        let now_ms = self.start_epoch.elapsed().as_millis() as u64;
        let seat_states: Vec<Arc<SeatListenerState>> = self
            .seats
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();

        for st in seat_states {
            let prev_ms = st.last_sample_ms.load(Ordering::Relaxed);
            let elapsed_ms = now_ms.saturating_sub(prev_ms);
            if elapsed_ms < 50 {
                continue;
            }
            let elapsed_sec = elapsed_ms as f64 / 1000.0;
            let cur_tx = st.bytes_tx.load(Ordering::Relaxed);
            let cur_rx = st.bytes_rx.load(Ordering::Relaxed);
            let prev_tx = st.last_sample_tx.swap(cur_tx, Ordering::Relaxed);
            let prev_rx = st.last_sample_rx.swap(cur_rx, Ordering::Relaxed);
            st.last_sample_ms.store(now_ms, Ordering::Relaxed);

            let delta_tx = (cur_tx - prev_tx).max(0) as f64;
            let delta_rx = (cur_rx - prev_rx).max(0) as f64;
            st.bytes_tx_per_sec
                .store((delta_tx / elapsed_sec).round() as i64, Ordering::Relaxed);
            st.bytes_rx_per_sec
                .store((delta_rx / elapsed_sec).round() as i64, Ordering::Relaxed);
        }
    }

    pub fn shutdown(&self) {
        self.master_cancel.cancel();
        if let Ok(mut map) = self.seats.lock() {
            for st in map.values() {
                stop_listener(st);
            }
            map.clear();
        }
    }

    fn start_listener(
        self: &Arc<Self>,
        st: &Arc<SeatListenerState>,
        seat: &AppSeat,
        enable_ipv6: bool,
    ) {
        if self.master_cancel.is_cancelled() {
            return;
        }

        let listen_port = if seat.local_port <= 0 {
            0u16
        } else {
            seat.local_port as u16
        };

        let listener_v4 = match bind_exclusive_loopback_listener(
            SocketAddr::from((Ipv4Addr::LOCALHOST, listen_port)),
            false,
        ) {
            Ok(l) => l,
            Err(err) => {
                *st.bound_config_port.lock().unwrap() = -1;
                st.bound_actual_port.store(-1, Ordering::Relaxed);
                HubEventLogger::default_logger().error(
                    "PROXY",
                    format!(
                        "席位「{}」(:{}) 监听失败（端口可能已被占用），已隔离跳过：{}",
                        seat.name, seat.local_port, err
                    ),
                );
                return;
            }
        };

        let actual_port = listener_v4
            .local_addr()
            .map(|a| a.port() as i64)
            .unwrap_or(seat.local_port as i64);

        let token = self.master_cancel.child_token();
        *st.bound_config_port.lock().unwrap() = seat.local_port;
        st.bound_actual_port.store(actual_port, Ordering::Relaxed);
        *st.bound_ipv6.lock().unwrap() = enable_ipv6;
        *st.cancel_token.lock().unwrap() = Some(token.clone());

        let srv = Arc::clone(self);
        let st_clone = Arc::clone(st);
        let tok_v4 = token.clone();
        tokio::spawn(async move {
            accept_loop(srv, st_clone, listener_v4, tok_v4).await;
        });

        // 开启 IPv6 开关时同步监听 [::1] 环回（绝不暴露到局域网）
        if enable_ipv6 {
            if let Ok(listener_v6) = bind_exclusive_loopback_listener(
                SocketAddr::from((Ipv6Addr::LOCALHOST, actual_port as u16)),
                true,
            ) {
                let srv6 = Arc::clone(self);
                let st6 = Arc::clone(st);
                tokio::spawn(async move {
                    accept_loop(srv6, st6, listener_v6, token).await;
                });
            }
        }
    }
}

impl Drop for MixedProxyServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn bind_exclusive_loopback_listener(addr: SocketAddr, is_ipv6: bool) -> io::Result<TcpListener> {
    let domain = if is_ipv6 { Domain::IPV6 } else { Domain::IPV4 };
    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
    if is_ipv6 {
        let _ = sock.set_only_v6(true);
    }

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{setsockopt, SOL_SOCKET, SO_EXCLUSIVEADDRUSE};
        let one: i32 = 1;
        unsafe {
            setsockopt(
                sock.as_raw_socket() as usize,
                SOL_SOCKET as i32,
                SO_EXCLUSIVEADDRUSE as i32,
                (&one as *const i32).cast::<u8>(),
                std::mem::size_of::<i32>() as i32,
            );
        }
    }

    #[cfg(not(windows))]
    {
        let _ = sock.set_reuse_address(true);
    }

    sock.set_nonblocking(true)?;
    sock.bind(&addr.into())?;
    sock.listen(1024)?;

    let std_listener: std::net::TcpListener = sock.into();
    TcpListener::from_std(std_listener)
}

fn stop_listener(st: &SeatListenerState) {
    if let Ok(mut tok_slot) = st.cancel_token.lock() {
        if let Some(tok) = tok_slot.take() {
            tok.cancel();
        }
    }
    if let Ok(mut bp) = st.bound_config_port.lock() {
        *bp = -1;
    }
    st.bound_actual_port.store(-1, Ordering::Relaxed);
}

async fn accept_loop(
    server: Arc<MixedProxyServer>,
    st: Arc<SeatListenerState>,
    listener: TcpListener,
    cancel: CancellationToken,
) {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            res = listener.accept() => {
                let Ok((stream, _)) = res else {
                    break;
                };
                let Ok(permit) = Arc::clone(&st.conn_semaphore).try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let srv = Arc::clone(&server);
                let st_c = Arc::clone(&st);
                let tok = cancel.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    handle_client(srv, st_c, stream, tok).await;
                });
            }
        }
    }
}

struct ActiveConnGuard<'a>(&'a SeatListenerState);
impl Drop for ActiveConnGuard<'_> {
    fn drop(&mut self) {
        self.0.active_connections.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn handle_client(
    server: Arc<MixedProxyServer>,
    st: Arc<SeatListenerState>,
    mut client: TcpStream,
    cancel: CancellationToken,
) {
    st.active_connections.fetch_add(1, Ordering::Relaxed);
    st.total_connections.fetch_add(1, Ordering::Relaxed);
    let _guard = ActiveConnGuard(&st);
    let _ = client.set_nodelay(true);

    let mut first_byte = [0u8; 1];
    let read_res = tokio::time::timeout(Duration::from_secs(15), client.read_exact(&mut first_byte)).await;
    if !matches!(read_res, Ok(Ok(_))) {
        return;
    }

    let _ = match first_byte[0] {
        0x05 => handle_socks5(&server, &st, &mut client, &cancel).await,
        0x04 => handle_socks4(&server, &st, &mut client, &cancel).await,
        b => handle_http(&server, &st, &mut client, b, &cancel).await,
    };
}

async fn handle_socks5(
    server: &MixedProxyServer,
    st: &SeatListenerState,
    client: &mut TcpStream,
    cancel: &CancellationToken,
) -> io::Result<()> {
    let hs = tokio::time::timeout(Duration::from_secs(15), async {
        let mut nm = [0u8; 1];
        client.read_exact(&mut nm).await?;
        let mut methods = vec![0u8; nm[0] as usize];
        client.read_exact(&mut methods).await?;
        client.write_all(&[0x05, 0x00]).await?;
        client.flush().await?;

        let mut req_hdr = [0u8; 4];
        client.read_exact(&mut req_hdr).await?;
        if req_hdr[0] != 0x05 || req_hdr[1] != 0x01 {
            let _ = client
                .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
            return Ok::<Option<(String, u16, u8)>, io::Error>(None);
        }

        let target_host = match req_hdr[3] {
            0x01 => {
                let mut ip = [0u8; 4];
                client.read_exact(&mut ip).await?;
                Ipv4Addr::from(ip).to_string()
            }
            0x03 => {
                let mut len_b = [0u8; 1];
                client.read_exact(&mut len_b).await?;
                let mut dom = vec![0u8; len_b[0] as usize];
                client.read_exact(&mut dom).await?;
                String::from_utf8_lossy(&dom).to_string()
            }
            0x04 => {
                let mut ip6 = [0u8; 16];
                client.read_exact(&mut ip6).await?;
                Ipv6Addr::from(ip6).to_string()
            }
            _ => {
                let _ = client
                    .write_all(&[0x05, 0x08, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                    .await;
                return Ok(None);
            }
        };
        let mut port_buf = [0u8; 2];
        client.read_exact(&mut port_buf).await?;
        let target_port = u16::from_be_bytes(port_buf);
        Ok(Some((target_host, target_port, req_hdr[3])))
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SOCKS5 握手超时"))??;

    let Some((mut target_host, target_port, atyp)) = hs else {
        return Ok(());
    };

    let (ipv6_enabled, sni_enabled) = {
        let cfg = server.config.read().unwrap();
        (cfg.isolation.enable_ipv6, cfg.isolation.tls_sni_recovery_enabled)
    };

    if !ipv6_enabled && (atyp == 0x04 || UpstreamConnector::is_ipv6_literal(&target_host)) {
        st.ipv6_blocked_count.fetch_add(1, Ordering::Relaxed);
        st.record_connection(
            target_host,
            target_port,
            false,
            "IPv6 策略拦截".to_string(),
            0,
            0,
            0,
            "BLOCKED_IPV6",
        );
        let _ = client
            .write_all(&[0x05, 0x08, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        let _ = client.flush().await;
        return Ok(());
    }

    if sni_enabled && is_fake_ip(&target_host) {
        client
            .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await?;
        client.flush().await?;

        let sw = Instant::now();
        let before = target_host.clone();
        let (recovered_host, initial_payload) =
            try_recover_sni_from_initial_packet(st, client, &target_host).await;
        target_host = recovered_host;
        let sni_recovered = !target_host.eq_ignore_ascii_case(&before);

        let dial = dial_upstream_or_block(server, st, &target_host, target_port).await;
        let Some(mut upstream) = dial.stream else {
            st.record_connection(
                target_host,
                target_port,
                sni_recovered,
                dial.route_summary,
                0,
                0,
                sw.elapsed().as_millis() as i64,
                dial.outcome,
            );
            return Ok(());
        };

        let mut pre_tx = 0i64;
        if let Some(payload) = initial_payload {
            if !payload.is_empty() {
                upstream.write_all(&payload).await?;
                upstream.flush().await?;
                st.bytes_tx.fetch_add(payload.len() as i64, Ordering::Relaxed);
                pre_tx += payload.len() as i64;
            }
        }
        let (p_tx, p_rx) = pump_bidirectional(st, client, &mut upstream, cancel).await;
        st.record_connection(
            target_host,
            target_port,
            sni_recovered,
            dial.route_summary,
            pre_tx + p_tx,
            p_rx,
            sw.elapsed().as_millis() as i64,
            "OK",
        );
        return Ok(());
    }

    let sw = Instant::now();
    let dial = dial_upstream_or_block(server, st, &target_host, target_port).await;
    let Some(mut upstream) = dial.stream else {
        st.record_connection(
            target_host,
            target_port,
            false,
            dial.route_summary,
            0,
            0,
            sw.elapsed().as_millis() as i64,
            dial.outcome,
        );
        let _ = client
            .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        return Ok(());
    };

    client
        .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await?;
    client.flush().await?;
    let (tx, rx) = pump_bidirectional(st, client, &mut upstream, cancel).await;
    st.record_connection(
        target_host,
        target_port,
        false,
        dial.route_summary,
        tx,
        rx,
        sw.elapsed().as_millis() as i64,
        "OK",
    );
    Ok(())
}

async fn handle_socks4(
    server: &MixedProxyServer,
    st: &SeatListenerState,
    client: &mut TcpStream,
    cancel: &CancellationToken,
) -> io::Result<()> {
    let hs = tokio::time::timeout(Duration::from_secs(15), async {
        let mut hdr = [0u8; 7];
        client.read_exact(&mut hdr).await?;
        if hdr[0] != 0x01 {
            let _ = client.write_all(&[0x00, 0x5B, 0, 0, 0, 0, 0, 0]).await;
            return Ok::<Option<(String, u16)>, io::Error>(None);
        }
        let port = u16::from_be_bytes([hdr[1], hdr[2]]);
        let is_4a = hdr[3] == 0 && hdr[4] == 0 && hdr[5] == 0 && hdr[6] != 0;
        let _ = read_null_terminated_ascii(client).await?;
        let host = if is_4a {
            read_null_terminated_ascii(client).await?
        } else {
            Ipv4Addr::new(hdr[3], hdr[4], hdr[5], hdr[6]).to_string()
        };
        Ok(Some((host, port)))
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SOCKS4 握手超时"))??;

    let Some((mut target_host, target_port)) = hs else {
        return Ok(());
    };

    let (ipv6_enabled, sni_enabled) = {
        let cfg = server.config.read().unwrap();
        (cfg.isolation.enable_ipv6, cfg.isolation.tls_sni_recovery_enabled)
    };

    if !ipv6_enabled && UpstreamConnector::is_ipv6_literal(&target_host) {
        st.ipv6_blocked_count.fetch_add(1, Ordering::Relaxed);
        st.record_connection(
            target_host,
            target_port,
            false,
            "IPv6 策略拦截".to_string(),
            0,
            0,
            0,
            "BLOCKED_IPV6",
        );
        let _ = client.write_all(&[0x00, 0x5B, 0, 0, 0, 0, 0, 0]).await;
        return Ok(());
    }

    if sni_enabled && is_fake_ip(&target_host) {
        client.write_all(&[0x00, 0x5A, 0, 0, 0, 0, 0, 0]).await?;
        client.flush().await?;

        let sw = Instant::now();
        let before = target_host.clone();
        let (recovered_host, initial_payload) =
            try_recover_sni_from_initial_packet(st, client, &target_host).await;
        target_host = recovered_host;
        let sni_recovered = !target_host.eq_ignore_ascii_case(&before);

        let dial = dial_upstream_or_block(server, st, &target_host, target_port).await;
        let Some(mut upstream) = dial.stream else {
            st.record_connection(
                target_host,
                target_port,
                sni_recovered,
                dial.route_summary,
                0,
                0,
                sw.elapsed().as_millis() as i64,
                dial.outcome,
            );
            return Ok(());
        };
        let mut pre_tx = 0i64;
        if let Some(payload) = initial_payload {
            if !payload.is_empty() {
                upstream.write_all(&payload).await?;
                upstream.flush().await?;
                st.bytes_tx.fetch_add(payload.len() as i64, Ordering::Relaxed);
                pre_tx += payload.len() as i64;
            }
        }
        let (p_tx, p_rx) = pump_bidirectional(st, client, &mut upstream, cancel).await;
        st.record_connection(
            target_host,
            target_port,
            sni_recovered,
            dial.route_summary,
            pre_tx + p_tx,
            p_rx,
            sw.elapsed().as_millis() as i64,
            "OK",
        );
        return Ok(());
    }

    let sw = Instant::now();
    let dial = dial_upstream_or_block(server, st, &target_host, target_port).await;
    let Some(mut upstream) = dial.stream else {
        st.record_connection(
            target_host,
            target_port,
            false,
            dial.route_summary,
            0,
            0,
            sw.elapsed().as_millis() as i64,
            dial.outcome,
        );
        let _ = client.write_all(&[0x00, 0x5B, 0, 0, 0, 0, 0, 0]).await;
        return Ok(());
    };
    client.write_all(&[0x00, 0x5A, 0, 0, 0, 0, 0, 0]).await?;
    client.flush().await?;
    let (tx, rx) = pump_bidirectional(st, client, &mut upstream, cancel).await;
    st.record_connection(
        target_host,
        target_port,
        false,
        dial.route_summary,
        tx,
        rx,
        sw.elapsed().as_millis() as i64,
        "OK",
    );
    Ok(())
}

async fn handle_http(
    server: &MixedProxyServer,
    st: &SeatListenerState,
    client: &mut TcpStream,
    first_byte: u8,
    cancel: &CancellationToken,
) -> io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
    buf.push(first_byte);
    let mut header_end = None;

    let read_res = tokio::time::timeout(Duration::from_secs(15), async {
        let mut tmp = vec![0u8; 4096];
        while buf.len() < 32768 {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = Some(pos + 4);
                break;
            }
            let n = client.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        Ok::<(), io::Error>(())
    })
    .await;

    if !matches!(read_res, Ok(Ok(()))) {
        return Ok(());
    }
    let Some(hdr_end) = header_end else {
        return Ok(());
    };

    let raw_headers = String::from_utf8_lossy(&buf[..hdr_end]).to_string();
    let extra_body = &buf[hdr_end..];
    let Some((req_line, _)) = raw_headers.split_once("\r\n") else {
        return Ok(());
    };
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 3 {
        return Ok(());
    }
    let method = parts[0].to_uppercase();
    let target = parts[1];

    let (ipv6_enabled, sni_enabled) = {
        let cfg = server.config.read().unwrap();
        (cfg.isolation.enable_ipv6, cfg.isolation.tls_sni_recovery_enabled)
    };

    if method == "CONNECT" {
        let (mut host, port) = parse_host_port(target, 443);

        if !ipv6_enabled && UpstreamConnector::is_ipv6_literal(&host) {
            st.ipv6_blocked_count.fetch_add(1, Ordering::Relaxed);
            st.record_connection(
                host,
                port,
                false,
                "IPv6 策略拦截".to_string(),
                0,
                0,
                0,
                "BLOCKED_IPV6",
            );
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway (IPv6 Disabled)\r\n\r\n")
                .await;
            let _ = client.flush().await;
            return Ok(());
        }

        if sni_enabled && is_fake_ip(&host) {
            client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await?;
            client.flush().await?;

            let sw = Instant::now();
            let before = host.clone();
            let (recovered_host, initial_payload) =
                try_recover_sni_from_initial_packet(st, client, &host).await;
            host = recovered_host;
            let sni_recovered = !host.eq_ignore_ascii_case(&before);

            let dial = dial_upstream_or_block(server, st, &host, port).await;
            let Some(mut upstream) = dial.stream else {
                st.record_connection(
                    host,
                    port,
                    sni_recovered,
                    dial.route_summary,
                    0,
                    0,
                    sw.elapsed().as_millis() as i64,
                    dial.outcome,
                );
                return Ok(());
            };
            let mut pre_tx = 0i64;
            if let Some(payload) = initial_payload {
                if !payload.is_empty() {
                    upstream.write_all(&payload).await?;
                    upstream.flush().await?;
                    st.bytes_tx.fetch_add(payload.len() as i64, Ordering::Relaxed);
                    pre_tx += payload.len() as i64;
                }
            }
            let (p_tx, p_rx) = pump_bidirectional(st, client, &mut upstream, cancel).await;
            st.record_connection(
                host,
                port,
                sni_recovered,
                dial.route_summary,
                pre_tx + p_tx,
                p_rx,
                sw.elapsed().as_millis() as i64,
                "OK",
            );
            return Ok(());
        }

        let sw = Instant::now();
        let dial = dial_upstream_or_block(server, st, &host, port).await;
        let Some(mut upstream) = dial.stream else {
            st.record_connection(
                host,
                port,
                false,
                dial.route_summary,
                0,
                0,
                sw.elapsed().as_millis() as i64,
                dial.outcome,
            );
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway (Kill Switch Blocked)\r\n\r\n")
                .await;
            return Ok(());
        };
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        client.flush().await?;
        let (tx, rx) = pump_bidirectional(st, client, &mut upstream, cancel).await;
        st.record_connection(
            host,
            port,
            false,
            dial.route_summary,
            tx,
            rx,
            sw.elapsed().as_millis() as i64,
            "OK",
        );
    } else {
        let Ok(uri) = Url::parse(target) else {
            return Ok(());
        };
        let host = uri
            .host_str()
            .unwrap_or("")
            .trim_matches(|c| c == '[' || c == ']')
            .to_string();
        let port = uri.port_or_known_default().unwrap_or(80);

        if !ipv6_enabled && UpstreamConnector::is_ipv6_literal(&host) {
            st.ipv6_blocked_count.fetch_add(1, Ordering::Relaxed);
            st.record_connection(
                host,
                port,
                false,
                "IPv6 策略拦截".to_string(),
                0,
                0,
                0,
                "BLOCKED_IPV6",
            );
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway (IPv6 Disabled)\r\n\r\n")
                .await;
            return Ok(());
        }

        let sw = Instant::now();
        let dial = dial_upstream_or_block(server, st, &host, port).await;
        let Some(mut upstream) = dial.stream else {
            st.record_connection(
                host,
                port,
                false,
                dial.route_summary,
                0,
                0,
                sw.elapsed().as_millis() as i64,
                dial.outcome,
            );
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway (Kill Switch Blocked)\r\n\r\n")
                .await;
            return Ok(());
        };

        let rewritten = rewrite_http_proxy_header(&raw_headers, &uri);
        upstream.write_all(rewritten.as_bytes()).await?;
        let mut pre_tx = rewritten.len() as i64;
        if !extra_body.is_empty() {
            upstream.write_all(extra_body).await?;
            pre_tx += extra_body.len() as i64;
        }
        upstream.flush().await?;
        st.bytes_tx.fetch_add(pre_tx, Ordering::Relaxed);
        let (p_tx, p_rx) = pump_bidirectional(st, client, &mut upstream, cancel).await;
        st.record_connection(
            host,
            port,
            false,
            dial.route_summary,
            pre_tx + p_tx,
            p_rx,
            sw.elapsed().as_millis() as i64,
            "OK",
        );
    }

    Ok(())
}

/// 兼容 TLS 1.3 后量子密钥共享 (ML-KEM) 超大 ClientHello 分包：最多累积读取 4 包 / 16KB
async fn try_recover_sni_from_initial_packet(
    st: &SeatListenerState,
    client: &mut TcpStream,
    original_host: &str,
) -> (String, Option<Vec<u8>>) {
    const MAX_PEEK: usize = 16384;
    let mut acc = Vec::with_capacity(4096);
    let mut buf = vec![0u8; 4096];

    let _ = tokio::time::timeout(Duration::from_millis(600), async {
        for _ in 0..4 {
            if acc.len() >= MAX_PEEK {
                break;
            }
            let to_read = buf.len().min(MAX_PEEK - acc.len());
            let Ok(n) = client.read(&mut buf[..to_read]).await else {
                break;
            };
            if n == 0 {
                break;
            }
            acc.extend_from_slice(&buf[..n]);

            if let Some(sni) = try_extract_sni(&acc) {
                st.sni_recovered_count.fetch_add(1, Ordering::Relaxed);
                return Some(sni);
            }
            if acc[0] != 0x16 {
                return None;
            }
            if acc.len() >= 5 {
                let expected_end = 5 + u16::from_be_bytes([acc[3], acc[4]]) as usize;
                if acc.len() >= expected_end {
                    return None;
                }
            }
        }
        None
    })
    .await
    .map(|opt| {
        if let Some(sni) = opt {
            return (sni, Some(acc.clone()));
        }
        (original_host.to_string(), (!acc.is_empty()).then(|| acc.clone()))
    });

    if let Some(sni) = try_extract_sni(&acc) {
        return (sni, Some(acc));
    }
    (
        original_host.to_string(),
        (!acc.is_empty()).then_some(acc),
    )
}

/// AI 核心认证与推理域名（任何情况下严禁省流分流，强制死锁主纯净住宅线路）
const AI_CORE_LOCKED_SUFFIXES: &[&str] = &[
    "openai.com",
    "chatgpt.com",
    "oaistatic.com",
    "oaiusercontent.com",
    "anthropic.com",
    "claude.ai",
    "claude.com",
    "googleapis.com",
    "google.com",
    "gstatic.com",
    "cursor.sh",
    "cursor.com",
    "codeium.com",
    "windsurf.com",
    "githubcopilot.com",
    "copilot-proxy.githubusercontent.com",
    "api.github.com",
    "zed.dev",
    "kiro.dev",
    "codewhisperer.us-east-1.amazonaws.com",
    "q.us-east-1.amazonaws.com",
    "trae.ai",
    "marscode.com",
    "byteoversea.com",
    "codebuddy.ai",
    "copilot.tencent.com",
    "deepseek.com",
    "moonshot.cn",
    "minimax.chat",
    "minimaxi.com",
    "openrouter.ai",
    "siliconflow.cn",
    "perplexity.ai",
    "x.ai",
    "grok.com",
    "auth0.com",
    "stripe.com",
    "challenges.cloudflare.com",
];

/// 非 AI 认证/推理的高带宽开发与包管理域名（开启席位「省流智能分流」后自动走廉价机房节点）
const DEV_SPLIT_DOMAIN_SUFFIXES: &[&str] = &[
    "github.com",
    "githubusercontent.com",
    "githubassets.com",
    "github.io",
    "npmjs.org",
    "npmjs.com",
    "yarnpkg.com",
    "pypi.org",
    "pythonhosted.org",
    "crates.io",
    "rust-lang.org",
    "marketplace.visualstudio.com",
    "vsassets.io",
    "open-vsx.org",
    "docker.io",
    "docker.com",
    "ghcr.io",
    "gcr.io",
    "quay.io",
    "huggingface.co",
    "hf.co",
    "brew.sh",
    "golang.org",
    "maven.org",
    "nuget.org",
    "packagist.org",
    "rubygems.org",
    "debian.org",
    "ubuntu.com",
    "alpinelinux.org",
];

fn host_matches_suffix(host_lower: &str, suffix: &str) -> bool {
    host_lower == suffix
        || (host_lower.len() > suffix.len()
            && host_lower.ends_with(suffix)
            && host_lower.as_bytes()[host_lower.len() - suffix.len() - 1] == b'.')
}

/// 判断目标域名是否允许命中「省流智能分流」（AI 核心域名永远锁定返回 false）
pub fn is_dev_split_eligible_domain(host: &str) -> bool {
    let clean = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if clean.is_empty() || clean.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    if AI_CORE_LOCKED_SUFFIXES
        .iter()
        .any(|s| host_matches_suffix(&clean, s))
    {
        return false;
    }
    DEV_SPLIT_DOMAIN_SUFFIXES
        .iter()
        .any(|s| host_matches_suffix(&clean, s))
}

/// 结合席位身份判断是否允许命中「省流智能分流」：
/// - GitHub Copilot 席位自身额外锁死 `github.com` 鉴权登录主域（纯下载制品域如 `objects.githubusercontent.com` / `codeload.github.com` 仍可省流）
pub fn is_dev_split_eligible_for_seat(seat_id: &str, host: &str) -> bool {
    let base_seat = seat_id.split(":inst:").next().unwrap_or(seat_id);
    if base_seat.eq_ignore_ascii_case("vscode-copilot") || base_seat.eq_ignore_ascii_case("copilot") {
        let clean = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if clean == "github.com" || clean == "www.github.com" {
            return false;
        }
    }
    is_dev_split_eligible_domain(host)
}

/// 校验节点已探测的归属国家/地区码是否与席位国家门禁匹配（供同组自动容灾严守门禁）
pub fn node_matches_expected_country(node: &ProxyNode, expected_country_code: &str) -> bool {
    let exp = expected_country_code.trim().to_ascii_uppercase();
    if exp.is_empty() {
        return true;
    }
    if let Some(ref p) = node.purity {
        if let Some(ref cc) = p.country_code {
            let norm = cc.trim().to_ascii_uppercase();
            if !norm.is_empty() {
                return norm == exp;
            }
        }
    }
    for token in node
        .isp_summary
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| t.len() == 2)
    {
        if token.eq_ignore_ascii_case(&exp) {
            return true;
        }
    }
    false
}

struct DialResult {
    stream: Option<BoxedStream>,
    route_summary: String,
    outcome: &'static str,
}

async fn dial_upstream_or_block(
    server: &MixedProxyServer,
    st: &SeatListenerState,
    target_host: &str,
    target_port: u16,
) -> DialResult {
    let seat = st.seat.read().unwrap().clone();
    if !server.connector.allow_loopback_target_for_test()
        && is_forbidden_proxy_target_host(target_host)
    {
        st.kill_switch_blocked_count.fetch_add(1, Ordering::Relaxed);
        HubEventLogger::default_logger().warn(
            "SECURITY",
            format!(
                "{} 安全拦截：禁止代理转发至环回或链路本地地址 ({target_host}:{target_port})",
                seat.name
            ),
        );
        return DialResult {
            stream: None,
            route_summary: "安全拦截 (禁止访问环回/链路本地地址)".to_string(),
            outcome: "BLOCKED",
        };
    }
    let is_stun_port = target_port == 3478 || target_port == 19302;
    if is_stun_port {
        HubEventLogger::default_logger().warn(
            "AUDIT",
            format!(
                "{} 检测到 WebRTC STUN 探测连接 ({target_host}:{target_port})，建议确认已开启 WebRTC 防泄露参数。",
                seat.name
            ),
        );
    }

    let (iso, relay_node, relay_unavailable_reason, dev_split_node, candidates) = {
        let cfg = server.config.read().unwrap();
        let configured_relay_id = seat
            .relay_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (relay, relay_unavail) = match configured_relay_id {
            Some(rid) => match cfg.nodes.iter().find(|n| n.id == rid) {
                Some(n) if n.enabled => (Some(n.clone()), None),
                Some(n) => (
                    None,
                    Some(format!("前置中转「{}」已被禁用", n.name)),
                ),
                None => (
                    None,
                    Some(format!("前置中转节点 ({rid}) 不存在或已被移除")),
                ),
            },
            None => (None, None),
        };
        let primary = seat
            .bound_node_id
            .as_deref()
            .and_then(|bid| cfg.nodes.iter().find(|n| n.id == bid && n.enabled))
            .cloned();
        let explicit_fb = seat
            .fallback_node_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .and_then(|fid| cfg.nodes.iter().find(|n| n.id == fid && n.enabled))
            .cloned();
        let dev_split = if is_dev_split_eligible_for_seat(&seat.id, target_host) {
            seat.dev_split_node_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .and_then(|did| cfg.nodes.iter().find(|n| n.id == did && n.enabled))
                .cloned()
        } else {
            None
        };

        let mut list: Vec<ProxyNode> = Vec::new();
        if let Some(ref p) = primary {
            list.push(p.clone());
        }
        if let Some(fb) = explicit_fb {
            if !list.iter().any(|x| x.id == fb.id) {
                list.push(fb);
            }
        }
        if seat.allow_same_group_failover {
            if let Some(ref p) = primary {
                let exp_cc = seat
                    .expected_country_code
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                for n in &cfg.nodes {
                    if !n.enabled
                        || n.group != p.group
                        || n.status == "offline"
                        || list.iter().any(|x| x.id == n.id)
                    {
                        continue;
                    }
                    // 同组自动容灾排除前置中转自身，防止将非目标地区的跳板节点顶替为落地出口
                    if relay.as_ref().is_some_and(|r| r.id == n.id) {
                        continue;
                    }
                    // 若开启前置中转，跳过与中转协议物理不兼容的候选节点
                    if let Some(ref r) = relay {
                        if ProxyNode::validate_chain_pair(r, n).is_err() {
                            continue;
                        }
                    }
                    // 若开启国家门禁，同组自动容灾严守预期国家码，绝不盲抓异国节点穿透门禁
                    if let Some(cc) = exp_cc {
                        if !node_matches_expected_country(n, cc) {
                            continue;
                        }
                    }
                    list.push(n.clone());
                }
            }
        }
        (cfg.isolation.clone(), relay, relay_unavail, dev_split, list)
    };

    let kill_switch = seat.kill_switch_enabled || iso.global_kill_switch;

    // 1. 省流智能分流优先（独立 5s 快速单跳尝试，不挤占主/备容灾 3 槽位；失败自动告警并回退主线路）
    if let Some(ref ds_node) = dev_split_node {
        if ds_node.allow_insecure && !ds_node.insecure_approved {
            HubEventLogger::default_logger().warn(
                "PROXY",
                format!(
                    "{} 省流分流节点「{}」跳过证书校验尚未批准，已跳过并回退主线路：{target_host}:{target_port}",
                    seat.name, ds_node.name
                ),
            );
        } else {
            let ds_timeout = Duration::from_secs(if candidates.is_empty() { 10 } else { 5 });
            match tokio::time::timeout(
                ds_timeout,
                server
                    .connector
                    .connect_via_node(ds_node, target_host, target_port, &iso),
            )
            .await
            {
                Ok(Ok(stream)) => {
                    let mut route_name = format!("[省流分流] {}", ds_node.name);
                    if is_stun_port {
                        route_name.push_str(" · STUN 探测");
                    }
                    return DialResult {
                        stream: Some(stream),
                        route_summary: route_name,
                        outcome: "OK",
                    };
                }
                Ok(Err(e)) => {
                    HubEventLogger::default_logger().warn(
                        "PROXY",
                        format!(
                            "{} 省流分流节点「{}」拨号失败（{e}），已自动回退主线路：{target_host}:{target_port}",
                            seat.name, ds_node.name
                        ),
                    );
                }
                Err(_) => {
                    HubEventLogger::default_logger().warn(
                        "PROXY",
                        format!(
                            "{} 省流分流节点「{}」连接超时，已自动回退主线路：{target_host}:{target_port}",
                            seat.name, ds_node.name
                        ),
                    );
                }
            }
        }
    }

    // 2. 已配置前置中转但中转节点已被禁用或丢失：严禁静默降级为物理网卡裸连落地
    if let Some(ref reason) = relay_unavailable_reason {
        if kill_switch {
            st.kill_switch_blocked_count.fetch_add(1, Ordering::Relaxed);
            HubEventLogger::default_logger().warn(
                "PROXY",
                format!(
                    "{} {reason}，已执行 Fail-Close 熔断（严禁静默降级直连）：{target_host}:{target_port}",
                    seat.name
                ),
            );
            return DialResult {
                stream: None,
                route_summary: format!("熔断拦截 ({reason})"),
                outcome: "KILLSWITCH",
            };
        }
        HubEventLogger::default_logger().warn(
            "PROXY",
            format!(
                "{} {reason}（已关闭熔断锁，临时降级直连落地）：{target_host}:{target_port}",
                seat.name
            ),
        );
    }

    if candidates.is_empty() {
        if kill_switch {
            st.kill_switch_blocked_count.fetch_add(1, Ordering::Relaxed);
            HubEventLogger::default_logger().warn(
                "PROXY",
                format!(
                    "{} 无可用绑定线路，触发熔断阻断：{target_host}:{target_port}",
                    seat.name
                ),
            );
            return DialResult {
                stream: None,
                route_summary: "熔断锁阻断 (无可用线路)".to_string(),
                outcome: "KILLSWITCH",
            };
        }
        match server
            .connector
            .connect_direct_physical(target_host, target_port, &iso)
            .await
        {
            Ok(phy) => {
                *st.last_effective_node_name.write().unwrap() = Some("物理网卡直出".to_string());
                return DialResult {
                    stream: Some(phy),
                    route_summary: "物理网卡直出".to_string(),
                    outcome: "OK",
                };
            }
            Err(_) => {
                return DialResult {
                    stream: None,
                    route_summary: "物理直出失败".to_string(),
                    outcome: "FAIL",
                };
            }
        }
    }

    let mut saw_unapproved_tls = false;
    let mut last_err: Option<String> = None;
    let bounded: Vec<ProxyNode> = candidates.into_iter().take(3).collect();
    let has_backup = bounded.len() > 1;

    for node in &bounded {
        if node.allow_insecure && !node.insecure_approved {
            saw_unapproved_tls = true;
            continue;
        }
        let use_relay = relay_node
            .as_ref()
            .is_some_and(|r| r.id != node.id && node.protocol != ProxyProtocol::DIRECT_PHYSICAL);
        if use_relay {
            if let Some(ref r) = relay_node {
                if r.allow_insecure && !r.insecure_approved {
                    saw_unapproved_tls = true;
                    last_err = Some(format!("前置中转「{}」跳过 TLS 证书校验尚未批准", r.name));
                    break;
                }
                if let Err(compat_err) = ProxyNode::validate_chain_pair(r, node) {
                    last_err = Some(compat_err);
                    continue;
                }
            }
        }

        // 双跳单次拨号预算 17s（高于内层两跳 8s+8s 及 sing-box detour 14s，避免腰斩分跳错误）
        let timeout_dur = Duration::from_secs(if use_relay {
            17
        } else if has_backup {
            6
        } else {
            12
        });
        let dial_fut = async {
            if use_relay {
                server
                    .connector
                    .connect_chain(relay_node.as_ref(), node, target_host, target_port, &iso)
                    .await
            } else {
                server
                    .connector
                    .connect_via_node(node, target_host, target_port, &iso)
                    .await
            }
        };

        match tokio::time::timeout(timeout_dur, dial_fut).await {
            Ok(Ok(stream)) => {
                let effective_name = if use_relay {
                    format!("{} → {}", relay_node.as_ref().unwrap().name, node.name)
                } else {
                    node.name.clone()
                };
                *st.last_effective_node_name.write().unwrap() = Some(effective_name.clone());
                let route_summary = if is_stun_port {
                    format!("{effective_name} · STUN 探测")
                } else {
                    effective_name
                };
                return DialResult {
                    stream: Some(stream),
                    route_summary,
                    outcome: "OK",
                };
            }
            Ok(Err(e)) => {
                let msg = e.to_string();
                let is_relay_hop_failure = use_relay && msg.starts_with(RELAY_HOP_ERR_PREFIX);
                last_err = Some(msg);
                // 第一跳前置中转自身不可达时，立即短路，不再拿同一故障中转重复试后续备用节点空耗 30s
                if is_relay_hop_failure {
                    break;
                }
            }
            Err(_) => {
                last_err = Some(if use_relay {
                    "双跳链式连接超时".to_string()
                } else {
                    "连接超时".to_string()
                });
            }
        }
    }

    if saw_unapproved_tls {
        st.kill_switch_blocked_count.fetch_add(1, Ordering::Relaxed);
        HubEventLogger::default_logger().warn(
            "PROXY",
            format!(
                "{} 节点跳过证书校验未获批准，已阻止连接：{target_host}:{target_port}",
                seat.name
            ),
        );
        return DialResult {
            stream: None,
            route_summary: "未批准跳过 TLS 证书校验".to_string(),
            outcome: "UNAPPROVED_TLS",
        };
    }

    if kill_switch {
        st.kill_switch_blocked_count.fetch_add(1, Ordering::Relaxed);
        let note = last_err
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| format!("（{s}）"))
            .unwrap_or_default();
        HubEventLogger::default_logger().warn(
            "PROXY",
            format!(
                "{} 上游拨号失败，已执行 Fail-Close 熔断：{target_host}:{target_port}{note}",
                seat.name
            ),
        );
        return DialResult {
            stream: None,
            route_summary: "Fail-Close 熔断拦截".to_string(),
            outcome: "KILLSWITCH",
        };
    }

    match server
        .connector
        .connect_direct_physical(target_host, target_port, &iso)
        .await
    {
        Ok(direct) => DialResult {
            stream: Some(direct),
            route_summary: "物理直连兜底".to_string(),
            outcome: "OK",
        },
        Err(_) => DialResult {
            stream: None,
            route_summary: "物理直连兜底失败".to_string(),
            outcome: "FAIL",
        },
    }
}

async fn pump_bidirectional(
    st: &SeatListenerState,
    client: &mut TcpStream,
    upstream: &mut BoxedStream,
    cancel: &CancellationToken,
) -> (i64, i64) {
    let (mut c_read, mut c_write) = client.split();
    let (mut u_read, mut u_write) = tokio::io::split(upstream);

    let session_tx = AtomicI64::new(0);
    let session_rx = AtomicI64::new(0);

    let c2u = async {
        let mut buf = vec![0u8; 32768];
        loop {
            let n = match c_read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if u_write.write_all(&buf[..n]).await.is_err() {
                break;
            }
            let _ = u_write.flush().await;
            st.bytes_tx.fetch_add(n as i64, Ordering::Relaxed);
            session_tx.fetch_add(n as i64, Ordering::Relaxed);
        }
        let _ = u_write.shutdown().await;
    };

    let u2c = async {
        let mut buf = vec![0u8; 32768];
        loop {
            let n = match u_read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if c_write.write_all(&buf[..n]).await.is_err() {
                break;
            }
            st.bytes_rx.fetch_add(n as i64, Ordering::Relaxed);
            session_rx.fetch_add(n as i64, Ordering::Relaxed);
        }
        let _ = c_write.shutdown().await;
    };

    tokio::select! {
        _ = cancel.cancelled() => {}
        _ = async {
            tokio::pin!(c2u);
            tokio::pin!(u2c);
            tokio::select! {
                _ = &mut c2u => {
                    let _ = tokio::time::timeout(Duration::from_secs(3), &mut u2c).await;
                }
                _ = &mut u2c => {
                    let _ = tokio::time::timeout(Duration::from_secs(3), &mut c2u).await;
                }
            }
        } => {}
    }

    (
        session_tx.load(Ordering::Relaxed),
        session_rx.load(Ordering::Relaxed),
    )
}

/// 改写明文 HTTP 代理请求头：绝对 URI -> 相对路径，剔除 Proxy-* 头并注入 `Connection: close`
pub fn rewrite_http_proxy_header(raw_headers: &str, uri: &Url) -> String {
    let lines: Vec<&str> = raw_headers.split("\r\n").collect();
    if lines.is_empty() {
        return raw_headers.to_string();
    }

    let mut filtered = Vec::with_capacity(lines.len() + 2);
    let first_parts: Vec<&str> = lines[0].split_whitespace().collect();
    let path_and_query = match uri.query() {
        Some(q) => format!("{}?{q}", uri.path()),
        None => uri.path().to_string(),
    };
    if first_parts.len() >= 3 {
        filtered.push(format!(
            "{} {} {}",
            first_parts[0], path_and_query, first_parts[2]
        ));
    } else {
        filtered.push(lines[0].to_string());
    }

    for &line in lines.iter().skip(1) {
        if line.is_empty() {
            continue;
        }
        let lower = line.to_lowercase();
        if lower.starts_with("proxy-connection:")
            || lower.starts_with("proxy-authorization:")
            || lower.starts_with("connection:")
        {
            continue;
        }
        filtered.push(line.to_string());
    }

    filtered.push("Connection: close".to_string());
    filtered.push(String::new());
    filtered.push(String::new());
    filtered.join("\r\n")
}

fn parse_host_port(target: &str, default_port: u16) -> (String, u16) {
    if let Some(rest) = target.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let ip6 = rest[..end].to_string();
            let port = rest[end + 1..]
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(default_port);
            return (ip6, port);
        }
    }
    if let Some((h, p_str)) = target.rsplit_once(':') {
        if let Ok(port) = p_str.parse::<u16>() {
            return (h.to_string(), port);
        }
    }
    (target.to_string(), default_port)
}

async fn read_null_terminated_ascii<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<String> {
    let mut out = Vec::with_capacity(64);
    let mut b = [0u8; 1];
    while out.len() < 512 {
        let n = stream.read(&mut b).await?;
        if n == 0 || b[0] == 0 {
            break;
        }
        out.push(b[0]);
    }
    Ok(String::from_utf8_lossy(&out).to_string())
}
