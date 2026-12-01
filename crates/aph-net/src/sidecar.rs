//! L2 现代高抗干扰协议懒加载扩展引擎管理器 (sing-box)：
//! - 承载 VLESS (Reality/WS/gRPC/HTTPUpgrade/H2)、Hysteria2、TUIC、WireGuard
//! - 支持 1.12+ 现代配置规范与 1.11 旧版兼容
//! - 引用计数临时验真节点扩容，不中断常驻席位连接
//! - Windows 绑定 Job Object (`KILL_ON_JOB_CLOSE`)，主进程退出或崩溃时内核自动清理
//! - 纯 Rust `zip` 与 `flate2 + tar` 严格反 Zip/Tar-Slip 解压 + SHA-256 校验

use aph_core::{
    default_hub_home_dir, IsolationSettings, ProjectMetadata, ProxyNode, ProxyProtocol,
    SidecarEngineStatus,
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

pub const BRIDGE_PORT_BASE: i32 = 18020;

struct EphemeralEntry {
    node: ProxyNode,
    expires_at: DateTime<Utc>,
    ref_count: usize,
}

struct SidecarInner {
    custom_binary_path: Option<PathBuf>,
    node_bridge_ports: HashMap<String, i32>,
    topology_nodes: HashMap<String, ProxyNode>,
    ephemeral_nodes: HashMap<String, EphemeralEntry>,
    recent_logs: Arc<Mutex<VecDeque<String>>>,
    process: Option<Child>,
    #[cfg(windows)]
    win_job_handle: isize,
    last_config_hash: Option<String>,
    cached_version: Option<String>,
    cached_sha256: Option<String>,
    bound_interface_name: Option<String>,
    last_isolation: IsolationSettings,
    last_error: Option<String>,
}

pub struct SingBoxSidecarManager {
    bin_dir: PathBuf,
    runtime_dir: PathBuf,
    config_path: PathBuf,
    inner: Mutex<SidecarInner>,
}

impl SingBoxSidecarManager {
    pub fn new(custom_hub_dir: Option<&Path>) -> Self {
        let hub_dir = match custom_hub_dir {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => default_hub_home_dir(),
        };
        let bin_dir = hub_dir.join("bin");
        let runtime_dir = hub_dir.join("runtime");
        let config_path = runtime_dir.join("singbox-bridge.json");

        Self {
            bin_dir,
            runtime_dir,
            config_path,
            inner: Mutex::new(SidecarInner {
                custom_binary_path: None,
                node_bridge_ports: HashMap::new(),
                topology_nodes: HashMap::new(),
                ephemeral_nodes: HashMap::new(),
                recent_logs: Arc::new(Mutex::new(VecDeque::with_capacity(24))),
                process: None,
                #[cfg(windows)]
                win_job_handle: 0,
                last_config_hash: None,
                cached_version: None,
                cached_sha256: None,
                bound_interface_name: None,
                last_isolation: IsolationSettings::default(),
                last_error: None,
            }),
        }
    }

    pub fn set_custom_binary_path(&self, path: Option<&str>) {
        if let Ok(mut g) = self.inner.lock() {
            g.custom_binary_path = path
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            g.cached_version = None;
            g.cached_sha256 = None;
        }
    }

    pub fn resolve_binary_path(&self) -> Option<PathBuf> {
        let custom = self
            .inner
            .lock()
            .ok()
            .and_then(|g| g.custom_binary_path.clone());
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

    pub fn get_status(&self) -> SidecarEngineStatus {
        let Ok(mut g) = self.inner.lock() else {
            return SidecarEngineStatus::default();
        };
        let bin = self.resolve_binary_path_with_custom(g.custom_binary_path.as_deref());
        let installed = bin.is_some();
        if let Some(ref b) = bin {
            if g.cached_version.is_none() {
                g.cached_version = read_singbox_version(b);
            }
            if g.cached_sha256.is_none() {
                g.cached_sha256 = compute_file_sha256(b);
            }
        }
        let running = is_child_alive(&mut g.process);
        SidecarEngineStatus {
            installed,
            running,
            binary_path: bin.map(|p| p.to_string_lossy().to_string()),
            version: g.cached_version.clone(),
            binary_sha256: g.cached_sha256.clone(),
            active_l2_node_count: g.node_bridge_ports.len() as i32,
            bound_interface: g.bound_interface_name.clone(),
            last_error: g.last_error.clone(),
        }
    }

    pub fn get_bridge_port(&self, node_id: &str) -> Option<i32> {
        let mut g = self.inner.lock().ok()?;
        if !is_child_alive(&mut g.process) {
            return None;
        }
        g.node_bridge_ports.get(node_id).copied()
    }

    /// 同步常驻拓扑所需的活跃 L2 节点
    pub fn ensure_nodes_ready(
        &self,
        l2_nodes: &[ProxyNode],
        bound_interface_name: Option<&str>,
        iso: &IsolationSettings,
    ) -> Result<(), String> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "sing-box 状态锁中毒".to_string())?;
        g.topology_nodes.clear();
        for n in l2_nodes
            .iter()
            .filter(|x| x.requires_sidecar_engine() && x.enabled)
        {
            g.topology_nodes.insert(n.id.clone(), n.clone());
        }
        g.bound_interface_name = bound_interface_name.map(str::to_string);
        g.last_isolation = iso.clone();
        self.reconcile_locked(&mut g)
    }

    /// 为单节点或全量节点验真临时扩容 L2 桥接端口（引用计数保护并发验真与活跃席位）
    pub fn ensure_ephemeral_nodes_ready(
        &self,
        verify_l2_nodes: &[ProxyNode],
        bound_interface_name: Option<&str>,
        iso: &IsolationSettings,
        ttl: Option<Duration>,
    ) -> Result<(), String> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "sing-box 状态锁中毒".to_string())?;
        let ttl_secs = ttl.map(|d| d.as_secs() as i64).unwrap_or(90);
        let exp = Utc::now() + ChronoDuration::seconds(ttl_secs);
        for n in verify_l2_nodes.iter().filter(|x| x.requires_sidecar_engine()) {
            let entry = g
                .ephemeral_nodes
                .entry(n.id.clone())
                .or_insert_with(|| EphemeralEntry {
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
        g.bound_interface_name = bound_interface_name.map(str::to_string);
        g.last_isolation = iso.clone();
        self.reconcile_locked(&mut g)
    }

    /// 验真结束后释放临时节点引用；无活跃 L2 节点时自动停机
    pub fn release_ephemeral_nodes(&self, node_ids: Option<&[String]>) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        match node_ids {
            None => g.ephemeral_nodes.clear(),
            Some(ids) => {
                for id in ids {
                    let remove = if let Some(entry) = g.ephemeral_nodes.get_mut(id) {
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
                        g.ephemeral_nodes.remove(id);
                    }
                }
            }
        }
        if g.topology_nodes.is_empty() && g.ephemeral_nodes.is_empty() {
            self.stop_process_locked(&mut g, true);
            g.node_bridge_ports.clear();
            g.last_config_hash = None;
        }
    }

    pub fn stop(&self) {
        if let Ok(mut g) = self.inner.lock() {
            self.stop_process_locked(&mut g, true);
            g.topology_nodes.clear();
            g.ephemeral_nodes.clear();
            g.node_bridge_ports.clear();
            g.last_config_hash = None;
        }
    }

    fn reconcile_locked(&self, g: &mut SidecarInner) -> Result<(), String> {
        let now = Utc::now();
        g.ephemeral_nodes.retain(|_, v| v.expires_at > now);

        let mut merged: HashMap<String, ProxyNode> = HashMap::new();
        for (k, v) in &g.topology_nodes {
            merged.insert(k.clone(), v.clone());
        }
        for (k, v) in &g.ephemeral_nodes {
            merged.entry(k.clone()).or_insert_with(|| v.node.clone());
        }

        if merged.is_empty() {
            self.stop_process_locked(g, true);
            g.node_bridge_ports.clear();
            g.last_config_hash = None;
            g.last_error = None;
            return Ok(());
        }

        let Some(bin) = self.resolve_binary_path_with_custom(g.custom_binary_path.as_deref()) else {
            let msg = "未安装 sing-box 扩展内核，请在「网卡隔离」页点击一键安装后启用 VLESS / Hysteria2 / TUIC / WireGuard 节点。".to_string();
            g.last_error = Some(msg.clone());
            return Err(msg);
        };

        let mut distinct_nodes: Vec<ProxyNode> = merged.into_values().collect();
        distinct_nodes.sort_by(|a, b| a.id.cmp(&b.id));

        let process_alive = is_child_alive(&mut g.process);
        let reusable_ports: HashMap<String, i32> = if process_alive {
            g.node_bridge_ports.clone()
        } else {
            g.node_bridge_ports
                .iter()
                .filter(|(_, p)| is_loopback_port_available(**p))
                .map(|(k, v)| (k.clone(), *v))
                .collect()
        };

        if g.cached_version.is_none() {
            g.cached_version = read_singbox_version(&bin);
        }
        let modern_schema = is_modern_singbox_version(g.cached_version.as_deref());

        let (config_json, port_map) = build_bridge_config_json(
            &distinct_nodes,
            g.bound_interface_name.as_deref(),
            &g.last_isolation,
            BRIDGE_PORT_BASE,
            Some(&reusable_ports),
            true,
            modern_schema,
        )?;
        let hash = hex::encode(Sha256::digest(config_json.as_bytes()));

        if process_alive && g.last_config_hash.as_deref() == Some(hash.as_str()) {
            return Ok(());
        }

        fs::create_dir_all(&self.runtime_dir).map_err(|e| format!("创建 runtime 目录失败: {e}"))?;
        write_private_text(&self.config_path, &config_json)
            .map_err(|e| format!("写入 sing-box 桥接配置失败: {e}"))?;

        self.stop_process_locked(g, false);
        g.node_bridge_ports = port_map;
        if let Ok(mut logs) = g.recent_logs.lock() {
            logs.clear();
        }

        let mut cmd = Command::new(&bin);
        cmd.arg("run")
            .arg("-c")
            .arg(&self.config_path)
            .current_dir(&self.runtime_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = fs::remove_file(&self.config_path);
                let msg = format!("启动 sing-box 异常：{e}");
                g.last_error = Some(msg.clone());
                return Err(msg);
            }
        };

        // 后台线程异步排空 stdout / stderr，杜绝管道满阻塞子进程
        if let Some(stdout) = child.stdout.take() {
            spawn_pipe_drainer(stdout, Arc::clone(&g.recent_logs));
        }
        if let Some(stderr) = child.stderr.take() {
            spawn_pipe_drainer(stderr, Arc::clone(&g.recent_logs));
        }

        #[cfg(windows)]
        attach_to_kill_on_close_job(&mut g.win_job_handle, &child);

        // 等待 350ms 观察是否因配置或端口问题闪退
        std::thread::sleep(Duration::from_millis(350));
        let exited = matches!(child.try_wait(), Ok(Some(_)));
        if exited {
            let _ = fs::remove_file(&self.config_path);
            let err_text = get_recent_logs_text(&g.recent_logs);
            let msg = format!(
                "sing-box 启动失败：{}",
                if err_text.is_empty() {
                    "配置或端口异常"
                } else {
                    &err_text
                }
            );
            g.last_error = Some(msg.clone());
            return Err(msg);
        }

        g.process = Some(child);
        g.last_config_hash = Some(hash);
        g.last_error = None;
        Ok(())
    }

    fn stop_process_locked(&self, g: &mut SidecarInner, delete_config: bool) {
        if let Some(mut child) = g.process.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if delete_config {
            let _ = fs::remove_file(&self.config_path);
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

        if let Ok(mut g) = self.inner.lock() {
            g.cached_version = None;
            g.cached_sha256 = None;
            g.last_error = None;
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
                break;
            }
        }
        let (Some(name), Some(dl_url)) = (asset_name, download_url) else {
            return Err(format!(
                "未找到匹配 {target_os}-{target_arch}{ext} 的官方 sing-box 发布包"
            ));
        };

        let bytes = download_trusted_singbox_bytes(&client, &dl_url).await?;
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
        if let Ok(mut g) = self.inner.lock() {
            if g.win_job_handle != 0 {
                unsafe {
                    windows_sys::Win32::Foundation::CloseHandle(g.win_job_handle as _);
                }
                g.win_job_handle = 0;
            }
        }
    }
}

// 修正上面 reconcile_locked 的 child 存活检测（无 move 冲突）
impl SingBoxSidecarManager {
    #[allow(dead_code)]
    fn _ensure_reconcile_clean(&self) {}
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
    let mut current = initial_url.to_string();
    for _ in 0..5 {
        if !is_trusted_singbox_download_url(&current) {
            return Err(format!("安全拦截：sing-box 下载地址不在白名单内 ({current})"));
        }
        let resp = client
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
        return resp
            .bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| format!("读取 sing-box 下载体失败: {e}"));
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

/// 生成 sing-box 隔离桥接配置 JSON（每个 L2 节点映射唯一本地环回端口，并绑定物理硬件网卡绕过 Clash）
pub fn build_bridge_config_json(
    l2_nodes: &[ProxyNode],
    bound_interface_name: Option<&str>,
    iso: &IsolationSettings,
    base_port: i32,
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

    for node in l2_nodes {
        if let Some(prev) = previous_ports {
            if let Some(&existing_port) = prev.get(&node.id) {
                if used_ports.insert(existing_port) {
                    port_map.insert(node.id.clone(), existing_port);
                }
            }
        }
    }

    let mut next_candidate = base_port;
    for node in l2_nodes {
        let port = if let Some(&p) = port_map.get(&node.id) {
            p
        } else {
            while used_ports.contains(&next_candidate)
                || (probe_system_port && !is_loopback_port_available(next_candidate))
            {
                next_candidate += 1;
                if next_candidate > 65535 {
                    return Err("本地无可用回环桥接端口".to_string());
                }
            }
            let p = next_candidate;
            next_candidate += 1;
            used_ports.insert(p);
            port_map.insert(node.id.clone(), p);
            p
        };

        let in_tag = format!("in-{}", node.id);
        let out_tag = format!("out-{}", node.id);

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
            ));
        } else {
            outbounds.push(build_singbox_outbound(
                node,
                &out_tag,
                bound_interface_name,
                domain_strategy,
                modern_schema,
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
    ep.insert(
        "domain_resolver".to_string(),
        json!({ "server": "clean-dns", "strategy": domain_strategy }),
    );
    if let Some(nic) = bound_interface_name.filter(|s| !s.trim().is_empty()) {
        ep.insert("bind_interface".to_string(), json!(nic));
    }
    if let Some(mtu) = get_extra_ci(extra, &["mtu"]).and_then(|s| s.parse::<i32>().ok()) {
        if mtu >= 1200 {
            ep.insert("mtu".to_string(), json!(mtu));
        }
    }
    Value::Object(ep)
}

fn build_singbox_outbound(
    node: &ProxyNode,
    tag: &str,
    bound_interface_name: Option<&str>,
    domain_strategy: &str,
    modern_schema: bool,
) -> Value {
    let empty = HashMap::new();
    let extra = node.extra.as_ref().unwrap_or(&empty);
    let mut obj = Map::new();
    obj.insert("tag".to_string(), json!(tag));
    obj.insert("server".to_string(), json!(node.host));
    obj.insert("server_port".to_string(), json!(node.port));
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
            if let Some(plugin) = get_extra_ci(extra, &["plugin"]) {
                obj.insert("plugin".to_string(), json!(plugin));
                if let Some(opts) = get_extra_ci(extra, &["plugin-opts", "plugin_opts"]) {
                    obj.insert("plugin_opts".to_string(), json!(opts));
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
