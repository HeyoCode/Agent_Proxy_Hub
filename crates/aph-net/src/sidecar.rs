//! L2 现代高抗干扰协议懒加载扩展引擎管理器 (sing-box)：
//! - 承载 VLESS (Reality/WS/gRPC/HTTPUpgrade/H2)、Hysteria2、TUIC、WireGuard 及原生 detour 双跳链
//! - 支持 1.12+ 现代配置规范与 1.11 旧版兼容
//! - 双平面物理隔离：常驻拓扑平面 (18020-18499) 与临时巡检/验真平面 (18500-18999) 独立双进程，巡检绝不中断活跃中转长连接
//! - 启动前 `sing-box check` 预校验 + 常驻平面失败自动回滚上一版健康配置；临时批量平面坏节点自动隔离剔除
//! - Windows 绑定 Job Object (`KILL_ON_JOB_CLOSE`)，主进程退出或崩溃时内核自动清理
//! - 纯 Rust `zip` 与 `flate2 + tar` 严格反 Zip/Tar-Slip 解压 + SHA-256 校验

use aph_core::{
    default_hub_home_dir, HubEventLogger, IsolationSettings, ProjectMetadata, ProxyNode,
    ProxyProtocol, SidecarEngineStatus,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use flate2::read::GzDecoder;
use reqwest::header::USER_AGENT;
use reqwest::{Client, Proxy};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tar::Archive;
use url::Url;
use zip::ZipArchive;

/// 常驻拓扑 sing-box 桥接起始端口（18020..=18499）
pub const BRIDGE_PORT_BASE: i32 = 18020;
pub const BRIDGE_PORT_MAX: i32 = 18499;
/// 临时巡检/验真 sing-box 桥接起始端口（18500..=18999，与常驻平面物理隔离）
pub const EPHEMERAL_BRIDGE_PORT_BASE: i32 = 18500;
pub const EPHEMERAL_BRIDGE_PORT_MAX: i32 = 18999;

/// sing-box 原生 `detour` 双跳链描述（第一跳前置中转 -> 第二跳落地 L2 节点）
#[derive(Debug, Clone)]
pub struct SidecarChainSpec {
    pub relay: ProxyNode,
    pub landing: ProxyNode,
}

impl SidecarChainSpec {
    pub fn key(&self) -> String {
        chain_bridge_key(&self.relay.id, &self.landing.id)
    }
}

/// 生成双跳链在端口映射表中的唯一键
pub fn chain_bridge_key(relay_id: &str, landing_id: &str) -> String {
    format!("chain:{relay_id}->{landing_id}")
}

struct EphemeralNodeEntry {
    node: ProxyNode,
    expires_at: DateTime<Utc>,
    ref_count: usize,
}

struct EphemeralChainEntry {
    chain: SidecarChainSpec,
    expires_at: DateTime<Utc>,
    ref_count: usize,
}

/// 临时平面 RAII 租约：持有期间保活临时单跳节点或双跳链，Drop 时自动释放引用计数
pub struct SidecarEphemeralLease {
    sidecar: Arc<SingBoxSidecarManager>,
    node_ids: Vec<String>,
    chain_keys: Vec<String>,
}

impl Drop for SidecarEphemeralLease {
    fn drop(&mut self) {
        if !self.node_ids.is_empty() {
            self.sidecar.release_ephemeral_nodes(Some(&self.node_ids));
        }
        if !self.chain_keys.is_empty() {
            self.sidecar.release_ephemeral_chains(Some(&self.chain_keys));
        }
    }
}

struct SidecarMeta {
    custom_binary_path: Option<PathBuf>,
    cached_version: Option<String>,
    cached_sha256: Option<String>,
    bound_interface_name: Option<String>,
    last_isolation: IsolationSettings,
}

struct SidecarPlane {
    label: &'static str,
    config_path: PathBuf,
    staging_config_path: PathBuf,
    port_base: i32,
    port_max: i32,
    port_map: HashMap<String, i32>,
    recent_logs: Arc<Mutex<VecDeque<String>>>,
    process: Option<Child>,
    #[cfg(windows)]
    win_job_handle: isize,
    last_config_hash: Option<String>,
    last_good_config_json: Option<String>,
    last_good_port_map: HashMap<String, i32>,
    last_error: Option<String>,
}

impl SidecarPlane {
    fn new(
        label: &'static str,
        config_path: PathBuf,
        staging_config_path: PathBuf,
        port_base: i32,
        port_max: i32,
    ) -> Self {
        Self {
            label,
            config_path,
            staging_config_path,
            port_base,
            port_max,
            port_map: HashMap::new(),
            recent_logs: Arc::new(Mutex::new(VecDeque::with_capacity(24))),
            process: None,
            #[cfg(windows)]
            win_job_handle: 0,
            last_config_hash: None,
            last_good_config_json: None,
            last_good_port_map: HashMap::new(),
            last_error: None,
        }
    }

    fn stop_process(&mut self, delete_config: bool) {
        if let Some(mut child) = self.process.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if delete_config {
            let _ = fs::remove_file(&self.config_path);
            let _ = fs::remove_file(&self.staging_config_path);
        }
    }
}

struct PrimaryPlaneState {
    topology_nodes: HashMap<String, ProxyNode>,
    topology_chains: HashMap<String, SidecarChainSpec>,
    plane: SidecarPlane,
}

struct EphemeralPlaneState {
    ephemeral_nodes: HashMap<String, EphemeralNodeEntry>,
    ephemeral_chains: HashMap<String, EphemeralChainEntry>,
    plane: SidecarPlane,
}

pub struct SingBoxSidecarManager {
    bin_dir: PathBuf,
    runtime_dir: PathBuf,
    meta: Mutex<SidecarMeta>,
    primary: Mutex<PrimaryPlaneState>,
    ephemeral: Mutex<EphemeralPlaneState>,
}

impl SingBoxSidecarManager {
    pub fn new(custom_hub_dir: Option<&Path>) -> Self {
        let hub_dir = match custom_hub_dir {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => default_hub_home_dir(),
        };
        let bin_dir = hub_dir.join("bin");
        let runtime_dir = hub_dir.join("runtime");

        Self {
            bin_dir,
            runtime_dir: runtime_dir.clone(),
            meta: Mutex::new(SidecarMeta {
                custom_binary_path: None,
                cached_version: None,
                cached_sha256: None,
                bound_interface_name: None,
                last_isolation: IsolationSettings::default(),
            }),
            primary: Mutex::new(PrimaryPlaneState {
                topology_nodes: HashMap::new(),
                topology_chains: HashMap::new(),
                plane: SidecarPlane::new(
                    "常驻拓扑",
                    runtime_dir.join("singbox-bridge.json"),
                    runtime_dir.join("singbox-bridge.staging.json"),
                    BRIDGE_PORT_BASE,
                    BRIDGE_PORT_MAX,
                ),
            }),
            ephemeral: Mutex::new(EphemeralPlaneState {
                ephemeral_nodes: HashMap::new(),
                ephemeral_chains: HashMap::new(),
                plane: SidecarPlane::new(
                    "临时探测",
                    runtime_dir.join("singbox-ephemeral.json"),
                    runtime_dir.join("singbox-ephemeral.staging.json"),
                    EPHEMERAL_BRIDGE_PORT_BASE,
                    EPHEMERAL_BRIDGE_PORT_MAX,
                ),
            }),
        }
    }

    pub fn set_custom_binary_path(&self, path: Option<&str>) {
        if let Ok(mut m) = self.meta.lock() {
            m.custom_binary_path = path
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            m.cached_version = None;
            m.cached_sha256 = None;
        }
    }

    pub fn resolve_binary_path(&self) -> Option<PathBuf> {
        let custom = self
            .meta
            .lock()
            .ok()
            .and_then(|m| m.custom_binary_path.clone());
        self.resolve_binary_path_with_custom(custom.as_deref())
    }

    fn resolve_binary_path_with_custom(&self, custom: Option<&Path>) -> Option<PathBuf> {
        if let Some(p) = custom {
            if p.is_file() {
                return Some(p.to_path_buf());
            }
        }
        let exe_name = if cfg!(windows) {
            "sing-box.exe"
        } else {
            "sing-box"
        };
        let managed = self.bin_dir.join(exe_name);
        if managed.is_file() {
            return Some(managed);
        }
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let candidate = dir.join(exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    fn resolve_bin_and_schema(&self) -> Result<(PathBuf, bool), String> {
        let mut m = self
            .meta
            .lock()
            .map_err(|_| "sing-box 元信息锁中毒".to_string())?;
        let Some(bin) = self.resolve_binary_path_with_custom(m.custom_binary_path.as_deref()) else {
            return Err(
                "未安装 sing-box 扩展内核，请在「网卡隔离」页点击一键安装后启用 VLESS / Hysteria2 / TUIC / WireGuard 节点或原生双跳。".to_string(),
            );
        };
        if m.cached_version.is_none() {
            m.cached_version = read_singbox_version(&bin);
        }
        let modern_schema = is_modern_singbox_version(m.cached_version.as_deref());
        Ok((bin, modern_schema))
    }

    pub fn get_status(&self) -> SidecarEngineStatus {
        let (installed, bin_path, version, sha256, bound_iface) = {
            let Ok(mut m) = self.meta.lock() else {
                return SidecarEngineStatus::default();
            };
            let bin = self.resolve_binary_path_with_custom(m.custom_binary_path.as_deref());
            let installed = bin.is_some();
            if let Some(ref b) = bin {
                if m.cached_version.is_none() {
                    m.cached_version = read_singbox_version(b);
                }
                if m.cached_sha256.is_none() {
                    m.cached_sha256 = compute_file_sha256(b);
                }
            }
            (
                installed,
                bin.map(|p| p.to_string_lossy().to_string()),
                m.cached_version.clone(),
                m.cached_sha256.clone(),
                m.bound_interface_name.clone(),
            )
        };

        let (primary_running, primary_count, primary_err) = self
            .primary
            .lock()
            .map(|mut p| {
                let alive = is_child_alive(&mut p.plane.process);
                (
                    alive,
                    if alive { p.plane.port_map.len() } else { 0 },
                    p.plane.last_error.clone(),
                )
            })
            .unwrap_or((false, 0, None));

        let (eph_running, eph_count, eph_err) = self
            .ephemeral
            .lock()
            .map(|mut e| {
                let alive = is_child_alive(&mut e.plane.process);
                (
                    alive,
                    if alive { e.plane.port_map.len() } else { 0 },
                    e.plane.last_error.clone(),
                )
            })
            .unwrap_or((false, 0, None));

        SidecarEngineStatus {
            installed,
            running: primary_running || eph_running,
            binary_path: bin_path,
            version,
            binary_sha256: sha256,
            active_l2_node_count: (primary_count + eph_count) as i32,
            bound_interface: bound_iface,
            last_error: primary_err.or(eph_err),
        }
    }

    /// 优先从常驻平面查找单跳 L2 节点桥接端口，未命中时再查临时探测平面
    pub fn get_bridge_port(&self, node_id: &str) -> Option<i32> {
        if let Ok(mut p) = self.primary.lock() {
            if is_child_alive(&mut p.plane.process) {
                if let Some(&port) = p.plane.port_map.get(node_id) {
                    return Some(port);
                }
            }
        }
        if let Ok(mut e) = self.ephemeral.lock() {
            if is_child_alive(&mut e.plane.process) {
                if let Some(&port) = e.plane.port_map.get(node_id) {
                    return Some(port);
                }
            }
        }
        None
    }

    /// 优先从常驻平面查找原生 `detour` 双跳链的本地桥接端口，未命中时再查临时探测平面
    pub fn get_chain_bridge_port(&self, relay_id: &str, landing_id: &str) -> Option<i32> {
        let key = chain_bridge_key(relay_id, landing_id);
        if let Ok(mut p) = self.primary.lock() {
            if is_child_alive(&mut p.plane.process) {
                if let Some(&port) = p.plane.port_map.get(&key) {
                    return Some(port);
                }
            }
        }
        if let Ok(mut e) = self.ephemeral.lock() {
            if is_child_alive(&mut e.plane.process) {
                if let Some(&port) = e.plane.port_map.get(&key) {
                    return Some(port);
                }
            }
        }
        None
    }

    /// 同步常驻拓扑所需的活跃 L2 单跳节点（向后兼容包装）
    pub fn ensure_nodes_ready(
        &self,
        l2_nodes: &[ProxyNode],
        bound_interface_name: Option<&str>,
        iso: &IsolationSettings,
    ) -> Result<(), String> {
        self.ensure_topology_ready(l2_nodes, &[], bound_interface_name, iso)
    }

    /// 同步常驻业务拓扑所需的活跃 L2 单跳节点与原生 `detour` 双跳链（完全独立于临时巡检平面）
    pub fn ensure_topology_ready(
        &self,
        l2_nodes: &[ProxyNode],
        chains: &[SidecarChainSpec],
        bound_interface_name: Option<&str>,
        iso: &IsolationSettings,
    ) -> Result<(), String> {
        if let Ok(mut m) = self.meta.lock() {
            m.bound_interface_name = bound_interface_name.map(str::to_string);
            m.last_isolation = iso.clone();
        }
        let mut p = self
            .primary
            .lock()
            .map_err(|_| "sing-box 常驻平面锁中毒".to_string())?;
        p.topology_nodes.clear();
        for n in l2_nodes
            .iter()
            .filter(|x| x.requires_sidecar_engine() && x.enabled)
        {
            p.topology_nodes.insert(n.id.clone(), n.clone());
        }
        p.topology_chains.clear();
        for c in chains {
            if c.landing.requires_sidecar_engine()
                && ProxyNode::validate_chain_pair(&c.relay, &c.landing).is_ok()
            {
                p.topology_chains.insert(c.key(), c.clone());
            }
        }

        let mut single_nodes: Vec<ProxyNode> = p.topology_nodes.values().cloned().collect();
        single_nodes.sort_by(|a, b| a.id.cmp(&b.id));
        let mut chain_list: Vec<SidecarChainSpec> = p.topology_chains.values().cloned().collect();
        chain_list.sort_by(|a, b| a.key().cmp(&b.key()));

        self.reconcile_plane(
            &mut p.plane,
            &single_nodes,
            &chain_list,
            bound_interface_name,
            iso,
            true,
        )
    }

    /// 为单节点或全量节点验真/巡检在独立「临时探测平面」按需扩容 L2 桥接端口（绝不干扰常驻席位进程）
    pub fn ensure_ephemeral_nodes_ready(
        &self,
        verify_l2_nodes: &[ProxyNode],
        bound_interface_name: Option<&str>,
        iso: &IsolationSettings,
        ttl: Option<Duration>,
    ) -> Result<(), String> {
        if let Ok(mut m) = self.meta.lock() {
            if bound_interface_name.is_some() {
                m.bound_interface_name = bound_interface_name.map(str::to_string);
            }
            m.last_isolation = iso.clone();
        }

        // 已在常驻平面健康运行的节点无需重复灌入临时平面，避免无谓重启临时进程
        let primary_alive_ids: HashSet<String> = self
            .primary
            .lock()
            .map(|mut p| {
                if is_child_alive(&mut p.plane.process) {
                    p.plane.port_map.keys().cloned().collect()
                } else {
                    HashSet::new()
                }
            })
            .unwrap_or_default();

        let incoming: Vec<ProxyNode> = verify_l2_nodes
            .iter()
            .filter(|x| x.requires_sidecar_engine() && !primary_alive_ids.contains(&x.id))
            .cloned()
            .collect();
        if incoming.is_empty() {
            return Ok(());
        }

        let mut e = self
            .ephemeral
            .lock()
            .map_err(|_| "sing-box 临时平面锁中毒".to_string())?;
        let ttl_secs = ttl.map(|d| d.as_secs() as i64).unwrap_or(90);
        let exp = Utc::now() + ChronoDuration::seconds(ttl_secs);
        for n in &incoming {
            let entry = e
                .ephemeral_nodes
                .entry(n.id.clone())
                .or_insert_with(|| EphemeralNodeEntry {
                    node: n.clone(),
                    expires_at: exp,
                    ref_count: 0,
                });
            entry.node = n.clone();
            entry.ref_count += 1;
            if exp > entry.expires_at {
                entry.expires_at = exp;
            }
        }

        let res = self.reconcile_ephemeral_locked(&mut e, bound_interface_name, iso);
        if res.is_err() && incoming.len() > 1 {
            // 批量巡检/验真遇坏订阅节点导致 check 失败时，自动隔离剔除畸形节点，保活其余正常节点
            if let Ok((bin, modern_schema)) = self.resolve_bin_and_schema() {
                let mut bad_ids = Vec::new();
                for n in &incoming {
                    if !self.check_single_ephemeral_candidate(
                        &bin,
                        modern_schema,
                        std::slice::from_ref(n),
                        &[],
                        bound_interface_name,
                        iso,
                    ) {
                        bad_ids.push(n.id.clone());
                    }
                }
                if !bad_ids.is_empty() {
                    HubEventLogger::default_logger().warn(
                        "ENGINE",
                        format!(
                            "临时探测平面自动隔离 {} 个不合法 L2 订阅节点配置，不影响常驻双跳连接",
                            bad_ids.len()
                        ),
                    );
                    for id in bad_ids {
                        e.ephemeral_nodes.remove(&id);
                    }
                    return self.reconcile_ephemeral_locked(&mut e, bound_interface_name, iso);
                }
            }
        }
        res
    }

    /// 为单次临时连接申请单跳 L2 节点并绑定 RAII 租约（若已在常驻平面存活则返回 None 零开销直用）
    pub fn acquire_ephemeral_node_lease(
        self: &Arc<Self>,
        node: &ProxyNode,
        bound_interface_name: Option<&str>,
        iso: &IsolationSettings,
    ) -> Result<(i32, Option<SidecarEphemeralLease>), String> {
        if let Some(p) = self.get_bridge_port(&node.id) {
            // 优先复用常驻平面；若已在临时平面存活仍增加一次引用计数，避免中途被其他巡检释放
            let in_primary = self
                .primary
                .lock()
                .map(|mut pr| is_child_alive(&mut pr.plane.process) && pr.plane.port_map.contains_key(&node.id))
                .unwrap_or(false);
            if in_primary {
                return Ok((p, None));
            }
        }
        self.ensure_ephemeral_nodes_ready(
            std::slice::from_ref(node),
            bound_interface_name,
            iso,
            Some(Duration::from_secs(120)),
        )?;
        let port = self
            .get_bridge_port(&node.id)
            .ok_or_else(|| "sing-box 本地桥接端口尚未就绪".to_string())?;
        Ok((
            port,
            Some(SidecarEphemeralLease {
                sidecar: Arc::clone(self),
                node_ids: vec![node.id.clone()],
                chain_keys: Vec::new(),
            }),
        ))
    }

    /// 为单次临时连接申请原生 `detour` 双跳链并绑定 RAII 租约（若已在常驻平面存活则返回 None 零开销直用）
    pub fn acquire_ephemeral_chain_lease(
        self: &Arc<Self>,
        relay: &ProxyNode,
        landing: &ProxyNode,
        bound_interface_name: Option<&str>,
        iso: &IsolationSettings,
    ) -> Result<(i32, Option<SidecarEphemeralLease>), String> {
        ProxyNode::validate_chain_pair(relay, landing)?;
        let key = chain_bridge_key(&relay.id, &landing.id);
        if let Some(port) = self.get_chain_bridge_port(&relay.id, &landing.id) {
            let in_primary = self
                .primary
                .lock()
                .map(|mut pr| is_child_alive(&mut pr.plane.process) && pr.plane.port_map.contains_key(&key))
                .unwrap_or(false);
            if in_primary {
                return Ok((port, None));
            }
        }

        let spec = SidecarChainSpec {
            relay: relay.clone(),
            landing: landing.clone(),
        };
        {
            let mut e = self
                .ephemeral
                .lock()
                .map_err(|_| "sing-box 临时平面锁中毒".to_string())?;
            let exp = Utc::now() + ChronoDuration::seconds(120);
            let entry = e
                .ephemeral_chains
                .entry(key.clone())
                .or_insert_with(|| EphemeralChainEntry {
                    chain: spec.clone(),
                    expires_at: exp,
                    ref_count: 0,
                });
            entry.chain = spec;
            entry.ref_count += 1;
            if exp > entry.expires_at {
                entry.expires_at = exp;
            }
            self.reconcile_ephemeral_locked(&mut e, bound_interface_name, iso)?;
        }

        let port = self
            .get_chain_bridge_port(&relay.id, &landing.id)
            .ok_or_else(|| "sing-box 双跳链式桥接端口尚未就绪".to_string())?;
        Ok((
            port,
            Some(SidecarEphemeralLease {
                sidecar: Arc::clone(self),
                node_ids: Vec::new(),
                chain_keys: vec![key],
            }),
        ))
    }

    /// 验真结束后释放临时单跳节点引用；临时平面为空时仅停临时进程，绝不触碰常驻平面
    pub fn release_ephemeral_nodes(&self, node_ids: Option<&[String]>) {
        let Ok(mut e) = self.ephemeral.lock() else {
            return;
        };
        match node_ids {
            None => e.ephemeral_nodes.clear(),
            Some(ids) => {
                for id in ids {
                    let remove = if let Some(entry) = e.ephemeral_nodes.get_mut(id) {
                        if entry.ref_count <= 1 {
                            true
                        } else {
                            entry.ref_count -= 1;
                            false
                        }
                    } else {
                        false
                    };
                    if remove {
                        e.ephemeral_nodes.remove(id);
                    }
                }
            }
        }
        let now = Utc::now();
        e.ephemeral_nodes.retain(|_, v| v.expires_at > now);
        e.ephemeral_chains.retain(|_, v| v.expires_at > now);
        if e.ephemeral_nodes.is_empty() && e.ephemeral_chains.is_empty() {
            e.plane.stop_process(true);
            e.plane.port_map.clear();
            e.plane.last_config_hash = None;
        }
    }

    /// 释放临时双跳链引用；临时平面为空时仅停临时进程
    pub fn release_ephemeral_chains(&self, chain_keys: Option<&[String]>) {
        let Ok(mut e) = self.ephemeral.lock() else {
            return;
        };
        match chain_keys {
            None => e.ephemeral_chains.clear(),
            Some(keys) => {
                for key in keys {
                    let remove = if let Some(entry) = e.ephemeral_chains.get_mut(key) {
                        if entry.ref_count <= 1 {
                            true
                        } else {
                            entry.ref_count -= 1;
                            false
                        }
                    } else {
                        false
                    };
                    if remove {
                        e.ephemeral_chains.remove(key);
                    }
                }
            }
        }
        let now = Utc::now();
        e.ephemeral_nodes.retain(|_, v| v.expires_at > now);
        e.ephemeral_chains.retain(|_, v| v.expires_at > now);
        if e.ephemeral_nodes.is_empty() && e.ephemeral_chains.is_empty() {
            e.plane.stop_process(true);
            e.plane.port_map.clear();
            e.plane.last_config_hash = None;
        }
    }

    pub fn stop(&self) {
        if let Ok(mut p) = self.primary.lock() {
            p.plane.stop_process(true);
            p.topology_nodes.clear();
            p.topology_chains.clear();
            p.plane.port_map.clear();
            p.plane.last_config_hash = None;
        }
        if let Ok(mut e) = self.ephemeral.lock() {
            e.plane.stop_process(true);
            e.ephemeral_nodes.clear();
            e.ephemeral_chains.clear();
            e.plane.port_map.clear();
            e.plane.last_config_hash = None;
        }
    }

    fn reconcile_ephemeral_locked(
        &self,
        e: &mut EphemeralPlaneState,
        bound_interface_name: Option<&str>,
        iso: &IsolationSettings,
    ) -> Result<(), String> {
        let now = Utc::now();
        e.ephemeral_nodes.retain(|_, v| v.expires_at > now);
        e.ephemeral_chains.retain(|_, v| v.expires_at > now);

        let mut single_nodes: Vec<ProxyNode> = e
            .ephemeral_nodes
            .values()
            .map(|v| v.node.clone())
            .collect();
        single_nodes.sort_by(|a, b| a.id.cmp(&b.id));
        let mut chain_list: Vec<SidecarChainSpec> = e
            .ephemeral_chains
            .values()
            .map(|v| v.chain.clone())
            .collect();
        chain_list.sort_by(|a, b| a.key().cmp(&b.key()));

        let eff_nic = bound_interface_name.map(str::to_string).or_else(|| {
            self.meta
                .lock()
                .ok()
                .and_then(|m| m.bound_interface_name.clone())
        });

        self.reconcile_plane(
            &mut e.plane,
            &single_nodes,
            &chain_list,
            eff_nic.as_deref(),
            iso,
            false,
        )
    }

    fn check_single_ephemeral_candidate(
        &self,
        bin: &Path,
        modern_schema: bool,
        nodes: &[ProxyNode],
        chains: &[SidecarChainSpec],
        bound_interface_name: Option<&str>,
        iso: &IsolationSettings,
    ) -> bool {
        let Ok((cfg_json, _)) = build_bridge_config_json_with_chains(
            nodes,
            chains,
            bound_interface_name,
            iso,
            EPHEMERAL_BRIDGE_PORT_BASE,
            EPHEMERAL_BRIDGE_PORT_MAX,
            None,
            false,
            modern_schema,
        ) else {
            return false;
        };
        let _ = fs::create_dir_all(&self.runtime_dir);
        let probe_path = self.runtime_dir.join("singbox-candidate-check.json");
        if write_private_text(&probe_path, &cfg_json).is_err() {
            return false;
        }
        let ok = run_singbox_check(bin, &probe_path).is_ok();
        let _ = fs::remove_file(&probe_path);
        ok
    }

    fn reconcile_plane(
        &self,
        plane: &mut SidecarPlane,
        single_nodes: &[ProxyNode],
        chains: &[SidecarChainSpec],
        bound_interface_name: Option<&str>,
        iso: &IsolationSettings,
        enable_rollback: bool,
    ) -> Result<(), String> {
        if single_nodes.is_empty() && chains.is_empty() {
            plane.stop_process(true);
            plane.port_map.clear();
            plane.last_config_hash = None;
            plane.last_error = None;
            return Ok(());
        }

        let (bin, modern_schema) = match self.resolve_bin_and_schema() {
            Ok(v) => v,
            Err(msg) => {
                plane.last_error = Some(msg.clone());
                return Err(msg);
            }
        };

        let process_alive = is_child_alive(&mut plane.process);
        let reusable_ports: HashMap<String, i32> = if process_alive {
            plane.port_map.clone()
        } else {
            plane
                .port_map
                .iter()
                .filter(|(_, p)| is_loopback_port_available(**p))
                .map(|(k, v)| (k.clone(), *v))
                .collect()
        };

        let (config_json, port_map) = build_bridge_config_json_with_chains(
            single_nodes,
            chains,
            bound_interface_name,
            iso,
            plane.port_base,
            plane.port_max,
            Some(&reusable_ports),
            true,
            modern_schema,
        )?;
        let hash = hex::encode(Sha256::digest(config_json.as_bytes()));

        if process_alive && plane.last_config_hash.as_deref() == Some(hash.as_str()) {
            return Ok(());
        }

        fs::create_dir_all(&self.runtime_dir).map_err(|e| format!("创建 runtime 目录失败: {e}"))?;
        // 1. 先落盘暂存配置并运行 `sing-box check` 预校验；校验失败绝不杀死当前正在运行的旧进程
        write_private_text(&plane.staging_config_path, &config_json)
            .map_err(|e| format!("写入 sing-box 预检配置失败: {e}"))?;
        if let Err(check_err) = run_singbox_check(&bin, &plane.staging_config_path) {
            let _ = fs::remove_file(&plane.staging_config_path);
            let msg = format!("sing-box ({}) 配置预校验未通过：{check_err}", plane.label);
            plane.last_error = Some(msg.clone());
            return Err(msg);
        }

        // 2. 预校验通过后再落正式配置并重启当前平面进程
        write_private_text(&plane.config_path, &config_json)
            .map_err(|e| format!("写入 sing-box 桥接配置失败: {e}"))?;
        let _ = fs::remove_file(&plane.staging_config_path);

        plane.stop_process(false);
        let spawn_res = spawn_singbox_process(&bin, &self.runtime_dir, plane);
        match spawn_res {
            Ok(child) => {
                plane.process = Some(child);
                plane.port_map = port_map.clone();
                plane.last_config_hash = Some(hash);
                plane.last_good_config_json = Some(config_json);
                plane.last_good_port_map = port_map;
                plane.last_error = None;
                Ok(())
            }
            Err(err_msg) => {
                plane.last_error = Some(err_msg.clone());
                // 常驻平面若新进程闪退，自动回滚到上一版已知健康配置，保护活跃双跳业务不断档
                if enable_rollback {
                    if let Some(prev_json) = plane.last_good_config_json.clone() {
                        if write_private_text(&plane.config_path, &prev_json).is_ok() {
                            if let Ok(restored) = spawn_singbox_process(&bin, &self.runtime_dir, plane) {
                                plane.process = Some(restored);
                                plane.port_map = plane.last_good_port_map.clone();
                                plane.last_config_hash = Some(hex::encode(Sha256::digest(prev_json.as_bytes())));
                                HubEventLogger::default_logger().warn(
                                    "ENGINE",
                                    format!("sing-box ({}) 新配置启动异常，已自动回滚至上一版健康配置：{err_msg}", plane.label),
                                );
                            }
                        }
                    }
                }
                Err(err_msg)
            }
        }
    }

    /// 从本地 .zip / .tar.gz 或直接二进制导入 sing-box 内核
    pub fn import_from_local_file(
        &self,
        source_path: &Path,
        expected_sha256: Option<&str>,
    ) -> Result<(String, SidecarEngineStatus), String> {
        if !source_path.is_file() {
            return Err("指定的本地内核文件不存在".to_string());
        }
        fs::create_dir_all(&self.bin_dir).map_err(|e| format!("创建 bin 目录失败: {e}"))?;
        let exe_name = if cfg!(windows) {
            "sing-box.exe"
        } else {
            "sing-box"
        };
        let target_bin = self.bin_dir.join(exe_name);
        let lower = source_path.to_string_lossy().to_lowercase();

        if lower.ends_with(".zip") {
            extract_from_zip_safe(source_path, &target_bin, expected_sha256)?;
        } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
            extract_from_tar_gz_safe(source_path, &target_bin, expected_sha256)?;
        } else {
            if let Some(exp) = expected_sha256.map(str::trim).filter(|s| !s.is_empty()) {
                let actual = compute_file_sha256(source_path).unwrap_or_default();
                if !actual.eq_ignore_ascii_case(exp) {
                    return Err(format!("内核 SHA-256 校验未通过: {actual}"));
                }
            }
            fs::copy(source_path, &target_bin).map_err(|e| format!("复制内核失败: {e}"))?;
            set_executable_permission(&target_bin);
        }

        if let Ok(mut m) = self.meta.lock() {
            m.cached_version = None;
            m.cached_sha256 = None;
        }
        if let Ok(mut p) = self.primary.lock() {
            p.plane.last_error = None;
        }
        if let Ok(mut e) = self.ephemeral.lock() {
            e.plane.last_error = None;
        }
        let status = self.get_status();
        Ok((
            format!(
                "已安全导入 sing-box 内核（{}）",
                status.version.as_deref().unwrap_or("已就绪")
            ),
            status,
        ))
    }

    /// 从 GitHub SagerNet/sing-box 官方 Release 一键下载并安全安装
    pub async fn install_latest(
        &self,
        optional_proxy_url: Option<&str>,
    ) -> Result<(String, SidecarEngineStatus), String> {
        let mut builder = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(180))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(p) = optional_proxy_url.map(str::trim).filter(|s| !s.is_empty()) {
            let proxy = Proxy::all(p).map_err(|e| format!("下载代理无效: {e}"))?;
            builder = builder.proxy(proxy);
        } else {
            builder = builder.no_proxy();
        }
        let client = builder.build().map_err(|e| e.to_string())?;

        let rel_resp = client
            .get("https://api.github.com/repos/SagerNet/sing-box/releases/latest")
            .header(USER_AGENT, format!("AgentProxyHub/{}", ProjectMetadata::VERSION))
            .send()
            .await
            .map_err(|e| format!("获取 sing-box Release 信息失败: {e}"))?;
        if !rel_resp.status().is_success() {
            return Err(format!(
                "GitHub Release 返回 HTTP {}",
                rel_resp.status().as_u16()
            ));
        }
        let rel_json: Value = rel_resp
            .json()
            .await
            .map_err(|e| format!("解析 sing-box Release JSON 失败: {e}"))?;

        let target_os = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let target_arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "amd64"
        };
        let ext = if cfg!(windows) { ".zip" } else { ".tar.gz" };

        let assets = rel_json
            .get("assets")
            .and_then(|v| v.as_array())
            .ok_or("Release 缺少 assets 列表")?;
        let mut asset_name = None;
        let mut download_url = None;
        let mut expected_archive_sha256: Option<String> = None;
        for a in assets {
            let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let dl = a
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let lower = name.to_lowercase();
            if lower.contains(&format!("{target_os}-{target_arch}")) && lower.ends_with(ext) {
                asset_name = Some(name.to_string());
                download_url = Some(dl.to_string());
                expected_archive_sha256 = a
                    .get("digest")
                    .and_then(|v| v.as_str())
                    .and_then(|d| d.trim().strip_prefix("sha256:"))
                    .map(str::trim)
                    .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
                    .map(|h| h.to_ascii_lowercase());
                break;
            }
        }
        let (Some(name), Some(dl_url)) = (asset_name, download_url) else {
            return Err(format!(
                "未找到匹配 {target_os}-{target_arch}{ext} 的官方 sing-box 发布包"
            ));
        };

        let bytes = download_trusted_singbox_bytes(&client, &dl_url).await?;
        if let Some(ref expected_hex) = expected_archive_sha256 {
            let mut hasher = Sha256::new();
            hasher.update(&bytes);
            let actual_hex = format!("{:x}", hasher.finalize());
            if !actual_hex.eq_ignore_ascii_case(expected_hex) {
                return Err(format!(
                    "sing-box 安装包 SHA-256 完整性校验失败（期望 {expected_hex}，实际 {actual_hex}），已中止安装"
                ));
            }
        }
        fs::create_dir_all(&self.bin_dir).map_err(|e| format!("创建 bin 目录失败: {e}"))?;
        let archive_path = self.bin_dir.join(format!("{name}.import-tmp"));
        fs::write(&archive_path, &bytes).map_err(|e| format!("写入临时压缩包失败: {e}"))?;

        let import_res = self.import_from_local_file(&archive_path, None);
        let _ = fs::remove_file(&archive_path);
        import_res
    }
}

impl Drop for SingBoxSidecarManager {
    fn drop(&mut self) {
        self.stop();
        #[cfg(windows)]
        {
            if let Ok(mut p) = self.primary.lock() {
                if p.plane.win_job_handle != 0 {
                    unsafe {
                        windows_sys::Win32::Foundation::CloseHandle(p.plane.win_job_handle as _);
                    }
                    p.plane.win_job_handle = 0;
                }
            }
            if let Ok(mut e) = self.ephemeral.lock() {
                if e.plane.win_job_handle != 0 {
                    unsafe {
                        windows_sys::Win32::Foundation::CloseHandle(e.plane.win_job_handle as _);
                    }
                    e.plane.win_job_handle = 0;
                }
            }
        }
    }
}

fn run_singbox_check(bin: &Path, config_path: &Path) -> Result<(), String> {
    let mut cmd = Command::new(bin);
    cmd.arg("check")
        .arg("-c")
        .arg(config_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("无法执行 sing-box check: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("退出码 {:?}", output.status.code())
    };
    Err(detail)
}

fn spawn_singbox_process(
    bin: &Path,
    runtime_dir: &Path,
    plane: &mut SidecarPlane,
) -> Result<Child, String> {
    if let Ok(mut logs) = plane.recent_logs.lock() {
        logs.clear();
    }
    let mut cmd = Command::new(bin);
    cmd.arg("run")
        .arg("-c")
        .arg(&plane.config_path)
        .current_dir(runtime_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 sing-box ({}) 异常：{e}", plane.label))?;

    if let Some(stdout) = child.stdout.take() {
        spawn_pipe_drainer(stdout, Arc::clone(&plane.recent_logs));
    }
    if let Some(stderr) = child.stderr.take() {
        spawn_pipe_drainer(stderr, Arc::clone(&plane.recent_logs));
    }

    #[cfg(windows)]
    attach_to_kill_on_close_job(&mut plane.win_job_handle, &child);

    // 等待 350ms 观察是否因运行时端口或网卡绑定问题闪退
    std::thread::sleep(Duration::from_millis(350));
    if matches!(child.try_wait(), Ok(Some(_))) {
        let err_text = get_recent_logs_text(&plane.recent_logs);
        return Err(format!(
            "sing-box ({}) 启动失败：{}",
            plane.label,
            if err_text.is_empty() {
                "配置或端口异常"
            } else {
                &err_text
            }
        ));
    }
    Ok(child)
}

fn spawn_pipe_drainer<R: std::io::Read + Send + 'static>(
    reader: R,
    logs: Arc<Mutex<VecDeque<String>>>,
) {
    std::thread::spawn(move || {
        let br = BufReader::new(reader);
        for line in br.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(mut q) = logs.lock() {
                if q.len() >= 24 {
                    q.pop_front();
                }
                q.push_back(trimmed.to_string());
            }
        }
    });
}

fn get_recent_logs_text(logs: &Arc<Mutex<VecDeque<String>>>) -> String {
    logs.lock()
        .map(|q| q.iter().cloned().collect::<Vec<_>>().join(" | "))
        .unwrap_or_default()
}

fn is_child_alive(proc_opt: &mut Option<Child>) -> bool {
    let Some(child) = proc_opt.as_mut() else {
        return false;
    };
    matches!(child.try_wait(), Ok(None))
}

fn write_private_text(path: &Path, content: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(content.as_bytes())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, content)
    }
}

fn set_executable_permission(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn read_singbox_version(bin: &Path) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.arg("version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("sing-box version ") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

fn compute_file_sha256(path: &Path) -> Option<String> {
    let mut f = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut f, &mut hasher).ok()?;
    Some(hex::encode(hasher.finalize()))
}

pub fn is_trusted_singbox_download_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.to_lowercase()) else {
        return false;
    };
    if host == "github.com" {
        return parsed.path().to_lowercase().starts_with("/sagernet/sing-box/");
    }
    matches!(
        host.as_str(),
        "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

async fn download_trusted_singbox_bytes(client: &Client, initial_url: &str) -> Result<Vec<u8>, String> {
    const MAX_SINGBOX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
    let mut current = initial_url.to_string();
    for _ in 0..5 {
        if !is_trusted_singbox_download_url(&current) {
            return Err(format!("安全拦截：sing-box 下载地址不在白名单内 ({current})"));
        }
        let mut resp = client
            .get(&current)
            .header(USER_AGENT, format!("AgentProxyHub/{}", ProjectMetadata::VERSION))
            .send()
            .await
            .map_err(|e| format!("下载 sing-box 失败: {e}"))?;
        let code = resp.status().as_u16();
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("sing-box 下载重定向缺少 Location")?;
            let base = Url::parse(&current).map_err(|e| e.to_string())?;
            current = base.join(loc).map_err(|e| e.to_string())?.to_string();
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("下载 sing-box 返回 HTTP {code}"));
        }
        if let Some(len) = resp.content_length() {
            if len as usize > MAX_SINGBOX_ARCHIVE_BYTES {
                return Err("sing-box 安装包体积超过 128MB 安全上限，已中止下载".to_string());
            }
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("读取 sing-box 下载体失败: {e}"))?
        {
            if out.len().saturating_add(chunk.len()) > MAX_SINGBOX_ARCHIVE_BYTES {
                return Err("sing-box 安装包体积超过 128MB 安全上限，已中止下载".to_string());
            }
            out.extend_from_slice(&chunk);
        }
        return Ok(out);
    }
    Err("sing-box 下载重定向次数过多".to_string())
}

/// 纯 Rust 安全解压 .zip 中的 sing-box（严格防 Zip-Slip + 仅提取目标单文件 + 可选 SHA-256 校验）
pub fn extract_from_zip_safe(
    zip_path: &Path,
    target_bin: &Path,
    expected_sha256: Option<&str>,
) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|e| format!("打开 zip 失败: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("解析 zip 失败: {e}"))?;
    let mut extracted = false;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("读取 zip 条目失败: {e}"))?;
        let name = entry.name().to_string();
        if name.starts_with('/') || name.starts_with('\\') || name.contains("..") || name.contains(':') {
            return Err(format!("检测到 zip 压缩包存在非法路径条目 (Zip-Slip): {name}"));
        }
        if entry.is_dir() {
            continue;
        }
        let file_name = Path::new(&name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if !extracted
            && (file_name.eq_ignore_ascii_case("sing-box.exe")
                || file_name.eq_ignore_ascii_case("sing-box"))
        {
            let tmp = PathBuf::from(format!("{}.extracting", target_bin.display()));
            let mut out = fs::File::create(&tmp).map_err(|e| format!("创建临时内核文件失败: {e}"))?;
            if let Err(e) = std::io::copy(&mut entry, &mut out) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("解压 sing-box 失败: {e}"));
            }
            drop(out);
            fs::rename(&tmp, target_bin).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("替换内核文件失败: {e}")
            })?;
            extracted = true;
        }
    }

    if !extracted {
        return Err("zip 解压后未找到合法的 sing-box 二进制文件".to_string());
    }

    if let Some(exp) = expected_sha256.map(str::trim).filter(|s| !s.is_empty()) {
        let actual = compute_file_sha256(target_bin).unwrap_or_default();
        if !actual.eq_ignore_ascii_case(exp) {
            let _ = fs::remove_file(target_bin);
            return Err(format!("内核 SHA-256 校验未通过: {actual}"));
        }
    }
    set_executable_permission(target_bin);
    Ok(())
}

/// 纯 Rust 安全解压 .tar.gz 中的 sing-box（严格防 Tar-Slip / 符号链接 / 硬链接 + 可选 SHA-256 校验）
pub fn extract_from_tar_gz_safe(
    tar_gz_path: &Path,
    target_bin: &Path,
    expected_sha256: Option<&str>,
) -> Result<(), String> {
    let file = fs::File::open(tar_gz_path).map_err(|e| format!("打开 tar.gz 失败: {e}"))?;
    let gz = GzDecoder::new(file);
    let mut archive = Archive::new(gz);
    let mut extracted = false;

    for entry_res in archive.entries().map_err(|e| format!("遍历 tar.gz 失败: {e}"))? {
        let mut entry = entry_res.map_err(|e| format!("读取 tar 条目失败: {e}"))?;
        let path = entry.path().map_err(|e| format!("读取 tar 路径失败: {e}"))?;
        let name = path.to_string_lossy().to_string();
        if path.is_absolute() || name.contains("..") || name.contains('\\') {
            return Err(format!("检测到 tar.gz 压缩包存在非法路径条目: {name}"));
        }
        let etype = entry.header().entry_type();
        if etype.is_symlink() || etype.is_hard_link() {
            return Err(format!("检测到 tar.gz 压缩包包含不安全链接条目 (Tar-Slip): {name}"));
        }
        if !etype.is_file() {
            continue;
        }
        let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if !extracted
            && (file_name.eq_ignore_ascii_case("sing-box")
                || file_name.eq_ignore_ascii_case("sing-box.exe"))
        {
            let tmp = PathBuf::from(format!("{}.extracting", target_bin.display()));
            let mut out = fs::File::create(&tmp).map_err(|e| format!("创建临时内核文件失败: {e}"))?;
            if let Err(e) = std::io::copy(&mut entry, &mut out) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("解压 sing-box 失败: {e}"));
            }
            drop(out);
            fs::rename(&tmp, target_bin).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("替换内核文件失败: {e}")
            })?;
            extracted = true;
        }
    }

    if !extracted {
        return Err("tar.gz 解压后未找到合法的 sing-box 二进制文件".to_string());
    }

    if let Some(exp) = expected_sha256.map(str::trim).filter(|s| !s.is_empty()) {
        let actual = compute_file_sha256(target_bin).unwrap_or_default();
        if !actual.eq_ignore_ascii_case(exp) {
            let _ = fs::remove_file(target_bin);
            return Err(format!("内核 SHA-256 校验未通过: {actual}"));
        }
    }
    set_executable_permission(target_bin);
    Ok(())
}

/// 探测指定本地环回端口当前是否可被独占绑定监听
pub fn is_loopback_port_available(port: i32) -> bool {
    if !(1024..=65535).contains(&port) {
        return false;
    }
    let Ok(sock) = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)) else {
        return false;
    };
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
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port as u16));
    sock.bind(&addr.into()).is_ok() && sock.listen(1).is_ok()
}

/// 判断 sing-box 版本是否为 1.12+ 现代配置规范
pub fn is_modern_singbox_version(version_text: Option<&str>) -> bool {
    let Some(raw) = version_text.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let token = raw
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_start_matches(['v', 'V']);
    let parts: Vec<&str> = token.split(['.', '-']).filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 {
        if let (Ok(major), Ok(minor)) = (parts[0].parse::<i32>(), parts[1].parse::<i32>()) {
            return major > 1 || (major == 1 && minor >= 12);
        }
    }
    true
}

/// 生成 sing-box 隔离桥接配置 JSON（向后兼容单跳 L2 包装）
pub fn build_bridge_config_json(
    l2_nodes: &[ProxyNode],
    bound_interface_name: Option<&str>,
    iso: &IsolationSettings,
    base_port: i32,
    previous_ports: Option<&HashMap<String, i32>>,
    probe_system_port: bool,
    modern_schema: bool,
) -> Result<(String, HashMap<String, i32>), String> {
    build_bridge_config_json_with_chains(
        l2_nodes,
        &[],
        bound_interface_name,
        iso,
        base_port,
        65535,
        previous_ports,
        probe_system_port,
        modern_schema,
    )
}

fn sanitize_singbox_tag_part(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "node".to_string()
    } else {
        cleaned
    }
}

/// 生成 sing-box 隔离桥接配置 JSON（支持单跳 L2 与 `detour` 原生双跳链，第一跳按节点 ID 自动去重共享）
#[allow(clippy::too_many_arguments)]
pub fn build_bridge_config_json_with_chains(
    l2_nodes: &[ProxyNode],
    chains: &[SidecarChainSpec],
    bound_interface_name: Option<&str>,
    iso: &IsolationSettings,
    base_port: i32,
    max_port: i32,
    previous_ports: Option<&HashMap<String, i32>>,
    probe_system_port: bool,
    modern_schema: bool,
) -> Result<(String, HashMap<String, i32>), String> {
    let mut port_map: HashMap<String, i32> = HashMap::new();
    let mut used_ports: HashSet<i32> = HashSet::new();
    let mut inbounds: Vec<Value> = Vec::new();
    let mut outbounds: Vec<Value> = Vec::new();
    let mut endpoints: Vec<Value> = Vec::new();
    let mut rules: Vec<Value> = Vec::new();
    // 记录已创建的直连物理网卡出站 tag（node_id -> outbound/endpoint tag），供同节点单跳与 detour 第一跳共享去重
    let mut hop1_tags: HashMap<String, String> = HashMap::new();

    let clean_dns_ip = if iso.doh_server_ip.trim().is_empty() {
        "223.5.5.5"
    } else {
        iso.doh_server_ip.trim()
    };
    let domain_strategy = if iso.enable_ipv6 {
        "prefer_ipv4"
    } else {
        "ipv4_only"
    };

    // 1. 优先复用已有端口映射（单跳与链式一并复用，降低重启时端口漂移）
    let mut all_keys: Vec<String> = l2_nodes.iter().map(|n| n.id.clone()).collect();
    for c in chains {
        all_keys.push(c.key());
    }
    for key in &all_keys {
        if let Some(prev) = previous_ports {
            if let Some(&existing_port) = prev.get(key) {
                if existing_port >= base_port
                    && existing_port <= max_port
                    && used_ports.insert(existing_port)
                {
                    port_map.insert(key.clone(), existing_port);
                }
            }
        }
    }

    let mut next_candidate = base_port;
    let mut alloc_port = |key: &str| -> Result<i32, String> {
        if let Some(&p) = port_map.get(key) {
            return Ok(p);
        }
        while used_ports.contains(&next_candidate)
            || (probe_system_port && !is_loopback_port_available(next_candidate))
        {
            next_candidate += 1;
            if next_candidate > max_port || next_candidate > 65535 {
                return Err("本地无可用回环桥接端口".to_string());
            }
        }
        let p = next_candidate;
        next_candidate += 1;
        used_ports.insert(p);
        port_map.insert(key.to_string(), p);
        Ok(p)
    };

    // 2. 生成全部单跳 L2 桥接（同时登记为 hop1_tags，使同一节点兼任省流单跳与前置中转时共享同一出站 tag）
    let mut seen_single_ids: HashSet<String> = HashSet::new();
    for node in l2_nodes {
        if !seen_single_ids.insert(node.id.clone()) {
            continue;
        }
        let port = alloc_port(&node.id)?;
        let safe_id = sanitize_singbox_tag_part(&node.id);
        let in_tag = format!("in-{safe_id}");
        let out_tag = format!("out-{safe_id}");

        inbounds.push(json!({
            "type": "socks",
            "tag": in_tag,
            "listen": "127.0.0.1",
            "listen_port": port
        }));

        if modern_schema && node.protocol == ProxyProtocol::WIREGUARD {
            endpoints.push(build_wireguard_endpoint(
                node,
                &out_tag,
                bound_interface_name,
                domain_strategy,
                None,
            ));
        } else {
            outbounds.push(build_singbox_outbound(
                node,
                &out_tag,
                bound_interface_name,
                domain_strategy,
                modern_schema,
                None,
            ));
        }
        hop1_tags.insert(node.id.clone(), out_tag.clone());

        rules.push(json!({
            "inbound": [in_tag],
            "outbound": out_tag
        }));
    }

    // 3. 生成原生 `detour` 双跳链（支持任意兼容 L1/L2 前置中转 -> L2 落地节点）
    let mut seen_chain_keys: HashSet<String> = HashSet::new();
    for chain in chains {
        let ckey = chain.key();
        if !seen_chain_keys.insert(ckey.clone()) {
            continue;
        }
        if ProxyNode::validate_chain_pair(&chain.relay, &chain.landing).is_err() {
            continue;
        }

        // 确保第一跳出站已创建（已作为单跳存在时直接复用其 tag，不重复创建）
        let hop1_tag = if let Some(existing_tag) = hop1_tags.get(&chain.relay.id) {
            existing_tag.clone()
        } else {
            let safe_r = sanitize_singbox_tag_part(&chain.relay.id);
            let r_tag = format!("out-hop1-{safe_r}");
            if modern_schema && chain.relay.protocol == ProxyProtocol::WIREGUARD {
                endpoints.push(build_wireguard_endpoint(
                    &chain.relay,
                    &r_tag,
                    bound_interface_name,
                    domain_strategy,
                    None,
                ));
            } else {
                outbounds.push(build_singbox_outbound(
                    &chain.relay,
                    &r_tag,
                    bound_interface_name,
                    domain_strategy,
                    modern_schema,
                    None,
                ));
            }
            hop1_tags.insert(chain.relay.id.clone(), r_tag.clone());
            r_tag
        };

        let port = alloc_port(&ckey)?;
        let safe_r = sanitize_singbox_tag_part(&chain.relay.id);
        let safe_l = sanitize_singbox_tag_part(&chain.landing.id);
        let in_tag = format!("in-chain-{safe_r}--{safe_l}");
        let out_tag = format!("out-chain-{safe_r}--{safe_l}");

        inbounds.push(json!({
            "type": "socks",
            "tag": in_tag,
            "listen": "127.0.0.1",
            "listen_port": port
        }));

        // 第二跳链式出站：设置 detour 指向第一跳，严格省去 bind_interface 与本地 domain_resolver（远端解析防污染）
        if modern_schema && chain.landing.protocol == ProxyProtocol::WIREGUARD {
            endpoints.push(build_wireguard_endpoint(
                &chain.landing,
                &out_tag,
                None,
                domain_strategy,
                Some(&hop1_tag),
            ));
        } else {
            outbounds.push(build_singbox_outbound(
                &chain.landing,
                &out_tag,
                None,
                domain_strategy,
                modern_schema,
                Some(&hop1_tag),
            ));
        }

        rules.push(json!({
            "inbound": [in_tag],
            "outbound": out_tag
        }));
    }

    let mut direct_out = Map::new();
    direct_out.insert("type".to_string(), json!("direct"));
    direct_out.insert("tag".to_string(), json!("direct"));
    if let Some(nic) = bound_interface_name.filter(|s| !s.trim().is_empty()) {
        direct_out.insert("bind_interface".to_string(), json!(nic));
    }
    outbounds.push(Value::Object(direct_out));

    // 节点服务器域名解析优先走绑定物理网卡的加密 DoH（避免明文 UDP 53 污染与窥探）
    let dns_server = if modern_schema {
        let mut obj = Map::new();
        obj.insert("type".to_string(), json!("https"));
        obj.insert("tag".to_string(), json!("clean-dns"));
        obj.insert("server".to_string(), json!(clean_dns_ip));
        obj.insert("server_port".to_string(), json!(443));
        obj.insert("path".to_string(), json!("/dns-query"));
        if let Some(nic) = bound_interface_name.filter(|s| !s.trim().is_empty()) {
            obj.insert("bind_interface".to_string(), json!(nic));
        }
        Value::Object(obj)
    } else {
        json!({
            "tag": "clean-dns",
            "address": format!("https://{clean_dns_ip}/dns-query"),
            "detour": "direct"
        })
    };

    let mut route_obj = Map::new();
    route_obj.insert("rules".to_string(), Value::Array(rules));
    route_obj.insert("final".to_string(), json!("direct"));
    route_obj.insert(
        "auto_detect_interface".to_string(),
        json!(bound_interface_name.is_none_or(|s| s.trim().is_empty())),
    );
    if modern_schema {
        route_obj.insert(
            "default_domain_resolver".to_string(),
            json!({
                "server": "clean-dns",
                "strategy": domain_strategy
            }),
        );
    }

    let mut root = Map::new();
    root.insert("log".to_string(), json!({ "level": "warn" }));
    root.insert(
        "dns".to_string(),
        json!({
            "servers": [dns_server],
            "strategy": domain_strategy
        }),
    );
    root.insert("inbounds".to_string(), Value::Array(inbounds));
    root.insert("outbounds".to_string(), Value::Array(outbounds));
    root.insert("route".to_string(), Value::Object(route_obj));
    if !endpoints.is_empty() {
        root.insert("endpoints".to_string(), Value::Array(endpoints));
    }

    let json_str = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| format!("序列化 sing-box 配置失败: {e}"))?;
    Ok((json_str, port_map))
}

fn get_extra_ci<'a>(extra: &'a HashMap<String, String>, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(v) = extra.get(*key) {
            if !v.trim().is_empty() {
                return Some(v.trim());
            }
        }
        if let Some((_, v)) = extra
            .iter()
            .find(|(k, v)| k.eq_ignore_ascii_case(key) && !v.trim().is_empty())
        {
            return Some(v.trim());
        }
    }
    None
}

fn build_alpn_vec(extra: &HashMap<String, String>) -> Option<Vec<String>> {
    let raw = get_extra_ci(extra, &["alpn"])?;
    let items: Vec<String> = raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    (!items.is_empty()).then_some(items)
}

fn split_ws_path_and_early_data(raw_path: &str) -> (String, Option<i32>) {
    let Some((base_path, query)) = raw_path.split_once('?') else {
        return (raw_path.to_string(), None);
    };
    let mut kept = Vec::new();
    let mut early_data = None;
    for part in query.split('&').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = part.split_once('=') {
            if k.eq_ignore_ascii_case("ed") {
                if let Ok(ed) = v.parse::<i32>() {
                    if ed > 0 {
                        early_data = Some(ed);
                        continue;
                    }
                }
            }
        }
        kept.push(part);
    }
    let mut norm = if base_path.is_empty() {
        "/".to_string()
    } else {
        base_path.to_string()
    };
    if !kept.is_empty() {
        norm.push('?');
        norm.push_str(&kept.join("&"));
    }
    (norm, early_data)
}

fn build_wireguard_endpoint(
    node: &ProxyNode,
    tag: &str,
    bound_interface_name: Option<&str>,
    domain_strategy: &str,
    detour_tag: Option<&str>,
) -> Value {
    let empty = HashMap::new();
    let extra = node.extra.as_ref().unwrap_or(&empty);
    let addr_raw = get_extra_ci(extra, &["address"]).unwrap_or("10.0.0.2/32");
    let local_addrs: Vec<&str> = addr_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    let mut peer = Map::new();
    peer.insert("address".to_string(), json!(node.host));
    peer.insert("port".to_string(), json!(node.port));
    peer.insert("allowed_ips".to_string(), json!(["0.0.0.0/0", "::/0"]));
    if let Some(pub_k) = get_extra_ci(extra, &["publickey", "public_key"]) {
        peer.insert("public_key".to_string(), json!(pub_k));
    }

    let mut ep = Map::new();
    ep.insert("type".to_string(), json!("wireguard"));
    ep.insert("tag".to_string(), json!(tag));
    ep.insert("address".to_string(), json!(local_addrs));
    ep.insert(
        "private_key".to_string(),
        json!(node.password.as_deref().unwrap_or("")),
    );
    ep.insert("peers".to_string(), json!([Value::Object(peer)]));
    if let Some(detour) = detour_tag.filter(|s| !s.trim().is_empty()) {
        // 链式第二跳通过 detour 走前置中转，绝不设置 bind_interface，避免与底层拨号器冲突
        ep.insert("detour".to_string(), json!(detour));
    } else {
        ep.insert(
            "domain_resolver".to_string(),
            json!({ "server": "clean-dns", "strategy": domain_strategy }),
        );
        if let Some(nic) = bound_interface_name.filter(|s| !s.trim().is_empty()) {
            ep.insert("bind_interface".to_string(), json!(nic));
        }
    }
    if let Some(mtu) = get_extra_ci(extra, &["mtu"]).and_then(|s| s.parse::<i32>().ok()) {
        if mtu >= 1200 {
            ep.insert("mtu".to_string(), json!(mtu));
        }
    }
    Value::Object(ep)
}

/// Shadowsocks `plugin` 严格白名单（仅允许常见安全混淆插件，自动兼容 Clash `obfs` / `simple-obfs` 别名，
/// 拒绝任意本地二进制路径或带分隔符/控制字符的命令注入参数）
pub fn normalize_safe_ss_plugin(raw: &str) -> Option<&'static str> {
    let clean = raw.trim().to_ascii_lowercase();
    match clean.as_str() {
        "obfs-local" | "obfs" | "simple-obfs" => Some("obfs-local"),
        "v2ray-plugin" => Some("v2ray-plugin"),
        _ => None,
    }
}

fn build_singbox_outbound(
    node: &ProxyNode,
    tag: &str,
    bound_interface_name: Option<&str>,
    domain_strategy: &str,
    modern_schema: bool,
    detour_tag: Option<&str>,
) -> Value {
    let empty = HashMap::new();
    let extra = node.extra.as_ref().unwrap_or(&empty);
    let mut obj = Map::new();
    obj.insert("tag".to_string(), json!(tag));
    obj.insert("server".to_string(), json!(node.host));
    obj.insert("server_port".to_string(), json!(node.port));
    if let Some(detour) = detour_tag.filter(|s| !s.trim().is_empty()) {
        // 链式第二跳使用 detour 走前置中转：不设 bind_interface（防冲突），不设本地 domain_resolver（将落地域名交由第一跳海外远端解析防 DNS 污染）
        obj.insert("detour".to_string(), json!(detour));
    } else {
        if let Some(nic) = bound_interface_name.filter(|s| !s.trim().is_empty()) {
            obj.insert("bind_interface".to_string(), json!(nic));
        }
        if modern_schema {
            obj.insert(
                "domain_resolver".to_string(),
                json!({ "server": "clean-dns", "strategy": domain_strategy }),
            );
        } else {
            obj.insert("domain_strategy".to_string(), json!(domain_strategy));
        }
    }

    match node.protocol {
        ProxyProtocol::VLESS => {
            obj.insert("type".to_string(), json!("vless"));
            obj.insert(
                "uuid".to_string(),
                json!(node.username.as_deref().unwrap_or("")),
            );
            if let Some(flow) = get_extra_ci(extra, &["flow"]) {
                obj.insert("flow".to_string(), json!(flow));
            }
            if let Some(pkt) =
                get_extra_ci(extra, &["packetEncoding", "packet-encoding", "packet_encoding"])
            {
                obj.insert("packet_encoding".to_string(), json!(pkt));
            }

            let sec = get_extra_ci(extra, &["security"])
                .unwrap_or("none")
                .to_lowercase();
            let tls_flag = get_extra_ci(extra, &["tls"])
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            if sec == "tls" || sec == "reality" || tls_flag {
                let mut tls = Map::new();
                tls.insert("enabled".to_string(), json!(true));
                tls.insert(
                    "server_name".to_string(),
                    json!(node.sni.as_deref().unwrap_or(&node.host)),
                );
                tls.insert(
                    "insecure".to_string(),
                    json!(node.allow_insecure && node.insecure_approved),
                );
                if let Some(fp) = get_extra_ci(extra, &["fp"]) {
                    tls.insert(
                        "utls".to_string(),
                        json!({ "enabled": true, "fingerprint": fp }),
                    );
                }
                if let Some(alpn) = build_alpn_vec(extra) {
                    tls.insert("alpn".to_string(), json!(alpn));
                }
                if sec == "reality" {
                    let mut reality = Map::new();
                    reality.insert("enabled".to_string(), json!(true));
                    if let Some(pbk) = get_extra_ci(extra, &["pbk"]) {
                        reality.insert("public_key".to_string(), json!(pbk));
                    }
                    if let Some(sid) = get_extra_ci(extra, &["sid"]) {
                        reality.insert("short_id".to_string(), json!(sid));
                    }
                    tls.insert("reality".to_string(), Value::Object(reality));
                }
                obj.insert("tls".to_string(), Value::Object(tls));
            }

            let net = get_extra_ci(extra, &["type"])
                .unwrap_or("tcp")
                .to_lowercase();
            match net.as_str() {
                "ws" => {
                    let mut ws = Map::new();
                    ws.insert("type".to_string(), json!("ws"));
                    let mut early_data = None;
                    if let Some(raw_p) = get_extra_ci(extra, &["path"]) {
                        let (clean_p, ed) = split_ws_path_and_early_data(raw_p);
                        ws.insert("path".to_string(), json!(clean_p));
                        early_data = ed;
                    }
                    if early_data.is_none() {
                        if let Some(ed) =
                            get_extra_ci(extra, &["max-early-data", "max_early_data"])
                                .and_then(|s| s.parse::<i32>().ok())
                        {
                            if ed > 0 {
                                early_data = Some(ed);
                            }
                        }
                    }
                    if let Some(ed) = early_data {
                        ws.insert("max_early_data".to_string(), json!(ed));
                        let hdr = get_extra_ci(
                            extra,
                            &["early-data-header-name", "early_data_header_name"],
                        )
                        .unwrap_or("Sec-WebSocket-Protocol");
                        ws.insert("early_data_header_name".to_string(), json!(hdr));
                    }
                    if let Some(h) = get_extra_ci(extra, &["host"]) {
                        ws.insert("headers".to_string(), json!({ "Host": h }));
                    }
                    obj.insert("transport".to_string(), Value::Object(ws));
                }
                "grpc" => {
                    let mut grpc = Map::new();
                    grpc.insert("type".to_string(), json!("grpc"));
                    if let Some(sn) = get_extra_ci(extra, &["serviceName", "service_name"]) {
                        grpc.insert("service_name".to_string(), json!(sn));
                    }
                    obj.insert("transport".to_string(), Value::Object(grpc));
                }
                "httpupgrade" => {
                    let mut hu = Map::new();
                    hu.insert("type".to_string(), json!("httpupgrade"));
                    if let Some(p) = get_extra_ci(extra, &["path"]) {
                        hu.insert("path".to_string(), json!(p));
                    }
                    if let Some(h) = get_extra_ci(extra, &["host"]) {
                        hu.insert("host".to_string(), json!(h));
                    }
                    obj.insert("transport".to_string(), Value::Object(hu));
                }
                "http" | "h2" => {
                    let mut tr = Map::new();
                    tr.insert("type".to_string(), json!("http"));
                    if let Some(p) = get_extra_ci(extra, &["path"]) {
                        tr.insert("path".to_string(), json!(p));
                    }
                    if let Some(h) = get_extra_ci(extra, &["host"]) {
                        let hosts: Vec<&str> = h
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .collect();
                        tr.insert("host".to_string(), json!(hosts));
                    }
                    obj.insert("transport".to_string(), Value::Object(tr));
                }
                _ => {}
            }
        }
        ProxyProtocol::HYSTERIA2 => {
            obj.insert("type".to_string(), json!("hysteria2"));
            obj.insert(
                "password".to_string(),
                json!(node.password.as_deref().unwrap_or("")),
            );
            if let Some(obfs) = get_extra_ci(extra, &["obfs"]) {
                let mut ob = Map::new();
                ob.insert("type".to_string(), json!(obfs));
                if let Some(pw) = get_extra_ci(extra, &["obfs-password"]) {
                    ob.insert("password".to_string(), json!(pw));
                }
                obj.insert("obfs".to_string(), Value::Object(ob));
            }
            let mut tls = Map::new();
            tls.insert("enabled".to_string(), json!(true));
            tls.insert(
                "server_name".to_string(),
                json!(node.sni.as_deref().unwrap_or(&node.host)),
            );
            tls.insert(
                "insecure".to_string(),
                json!(node.allow_insecure && node.insecure_approved),
            );
            if let Some(alpn) = build_alpn_vec(extra) {
                tls.insert("alpn".to_string(), json!(alpn));
            }
            obj.insert("tls".to_string(), Value::Object(tls));
        }
        ProxyProtocol::TUIC => {
            obj.insert("type".to_string(), json!("tuic"));
            obj.insert(
                "uuid".to_string(),
                json!(node.username.as_deref().unwrap_or("")),
            );
            if let Some(pw) = node.password.as_deref().filter(|s| !s.trim().is_empty()) {
                obj.insert("password".to_string(), json!(pw));
            }
            obj.insert(
                "congestion_control".to_string(),
                json!(get_extra_ci(extra, &["congestion_control"]).unwrap_or("bbr")),
            );
            let mut tls = Map::new();
            tls.insert("enabled".to_string(), json!(true));
            tls.insert(
                "server_name".to_string(),
                json!(node.sni.as_deref().unwrap_or(&node.host)),
            );
            tls.insert(
                "insecure".to_string(),
                json!(node.allow_insecure && node.insecure_approved),
            );
            if let Some(alpn) = build_alpn_vec(extra) {
                tls.insert("alpn".to_string(), json!(alpn));
            }
            obj.insert("tls".to_string(), Value::Object(tls));
        }
        ProxyProtocol::WIREGUARD => {
            obj.insert("type".to_string(), json!("wireguard"));
            obj.insert(
                "private_key".to_string(),
                json!(node.password.as_deref().unwrap_or("")),
            );
            if let Some(pub_k) = get_extra_ci(extra, &["publickey", "public_key"]) {
                obj.insert("peer_public_key".to_string(), json!(pub_k));
            }
            let addr_raw = get_extra_ci(extra, &["address"]).unwrap_or("10.0.0.2/32");
            let local_addrs: Vec<&str> = addr_raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            obj.insert("local_address".to_string(), json!(local_addrs));
            if let Some(mtu) = get_extra_ci(extra, &["mtu"]).and_then(|s| s.parse::<i32>().ok()) {
                if mtu >= 1200 {
                    obj.insert("mtu".to_string(), json!(mtu));
                }
            }
        }
        ProxyProtocol::SHADOWSOCKS => {
            obj.insert("type".to_string(), json!("shadowsocks"));
            obj.insert(
                "method".to_string(),
                json!(node.method.as_deref().unwrap_or("2022-blake3-aes-128-gcm")),
            );
            obj.insert(
                "password".to_string(),
                json!(node.password.as_deref().unwrap_or("")),
            );
            if let Some(raw_plugin) = get_extra_ci(extra, &["plugin"]) {
                if let Some(safe_plugin) = normalize_safe_ss_plugin(raw_plugin) {
                    obj.insert("plugin".to_string(), json!(safe_plugin));
                    if let Some(opts) = get_extra_ci(extra, &["plugin-opts", "plugin_opts"]) {
                        let clean_opts = opts.trim();
                        if !clean_opts.is_empty()
                            && clean_opts.len() <= 512
                            && !clean_opts.chars().any(|c| c.is_control())
                        {
                            obj.insert("plugin_opts".to_string(), json!(clean_opts));
                        }
                    }
                } else {
                    HubEventLogger::default_logger().warn(
                        "SECURITY",
                        format!(
                            "已拒绝 Shadowsocks 节点「{}」的非白名单 plugin 参数（防任意命令执行）",
                            node.name
                        ),
                    );
                }
            }
            if let Some(mux) = build_multiplex_value(extra) {
                obj.insert("multiplex".to_string(), mux);
            }
        }
        ProxyProtocol::TROJAN => {
            obj.insert("type".to_string(), json!("trojan"));
            obj.insert(
                "password".to_string(),
                json!(node.password.as_deref().unwrap_or("")),
            );
            let mut tls = Map::new();
            tls.insert("enabled".to_string(), json!(true));
            tls.insert(
                "server_name".to_string(),
                json!(node.sni.as_deref().unwrap_or(&node.host)),
            );
            tls.insert(
                "insecure".to_string(),
                json!(node.allow_insecure && node.insecure_approved),
            );
            if let Some(fp) = get_extra_ci(extra, &["fp"]) {
                tls.insert(
                    "utls".to_string(),
                    json!({ "enabled": true, "fingerprint": fp }),
                );
            }
            if let Some(alpn) = build_alpn_vec(extra) {
                tls.insert("alpn".to_string(), json!(alpn));
            }
            obj.insert("tls".to_string(), Value::Object(tls));
            if let Some(mux) = build_multiplex_value(extra) {
                obj.insert("multiplex".to_string(), mux);
            }
        }
        ProxyProtocol::SOCKS5 => {
            obj.insert("type".to_string(), json!("socks"));
            obj.insert("version".to_string(), json!("5"));
            if let Some(u) = node.username.as_deref().filter(|s| !s.is_empty()) {
                obj.insert("username".to_string(), json!(u));
                if let Some(p) = node.password.as_deref() {
                    obj.insert("password".to_string(), json!(p));
                }
            }
        }
        ProxyProtocol::SOCKS4 => {
            obj.insert("type".to_string(), json!("socks"));
            obj.insert("version".to_string(), json!("4a"));
        }
        ProxyProtocol::HTTP | ProxyProtocol::HTTPS => {
            obj.insert("type".to_string(), json!("http"));
            if let Some(u) = node.username.as_deref().filter(|s| !s.is_empty()) {
                obj.insert("username".to_string(), json!(u));
                if let Some(p) = node.password.as_deref() {
                    obj.insert("password".to_string(), json!(p));
                }
            }
            if node.protocol == ProxyProtocol::HTTPS {
                let mut tls = Map::new();
                tls.insert("enabled".to_string(), json!(true));
                tls.insert(
                    "server_name".to_string(),
                    json!(node.sni.as_deref().unwrap_or(&node.host)),
                );
                tls.insert(
                    "insecure".to_string(),
                    json!(node.allow_insecure && node.insecure_approved),
                );
                obj.insert("tls".to_string(), Value::Object(tls));
            }
        }
        _ => {}
    }

    // 为 VLESS 等支持多路复用的出站补充 multiplex 透传（支持 h2mux / padding 抗流量分析）
    if node.protocol == ProxyProtocol::VLESS && !obj.contains_key("multiplex") {
        if let Some(mux) = build_multiplex_value(extra) {
            obj.insert("multiplex".to_string(), mux);
        }
    }

    Value::Object(obj)
}

fn build_multiplex_value(extra: &HashMap<String, String>) -> Option<Value> {
    let raw = get_extra_ci(extra, &["multiplex", "mux", "smux"])?;
    if !(raw == "1" || raw.eq_ignore_ascii_case("true") || raw.eq_ignore_ascii_case("h2mux")) {
        return None;
    }
    let protocol = get_extra_ci(extra, &["mux_protocol", "mux-protocol", "muxProtocol"])
        .unwrap_or("h2mux");
    let padding = get_extra_ci(extra, &["mux_padding", "mux-padding", "padding"])
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(true);
    let max_streams = get_extra_ci(extra, &["mux_max_streams", "max-streams", "max_streams"])
        .and_then(|v| v.parse::<i32>().ok())
        .filter(|&n| n > 0 && n <= 64)
        .unwrap_or(8);
    Some(json!({
        "enabled": true,
        "protocol": protocol,
        "max_streams": max_streams,
        "padding": padding
    }))
}

#[cfg(windows)]
fn attach_to_kill_on_close_job(job_slot: &mut isize, child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use std::ptr;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    unsafe {
        if *job_slot == 0 {
            let h = CreateJobObjectW(ptr::null(), ptr::null());
            if !h.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                *job_slot = h as isize;
            }
        }
        if *job_slot != 0 {
            let _ = AssignProcessToJobObject(*job_slot as _, child.as_raw_handle() as _);
        }
    }
}
