//! Clash Verge Rev / Mihomo / Clash Party 进程级无损热桥接与实时引流态感知模块。
//!
//! 方案 C（模式 A）核心职责：
//! 1. **实时引流态精准感知（杜绝假阳性）**：
//!    同时验证 Mihomo 控制面在线（Windows 命名管道 / Unix Domain Socket / TCP External Controller）
//!    **且** 数据面正在接管流量（操作系统代理启用并指向 Clash 端口，或 Clash/Mihomo TUN 虚拟网卡处于 Up 状态）。
//! 2. **双层幂等无损注入与精确还原**：
//!    - 持久层：在 Clash Verge `profiles/Script.js` 末尾注入受控包装块，防订阅更新覆盖；
//!    - 运行时层：在 `clash-verge.yaml` / `config.yaml` 注入本地 HTTP 出口节点 `APH-Gemini-Desktop`
//!      及置顶防环路规则（`AgentProxyHub` / `sing-box` -> `DIRECT`）与目标分流规则（`Gemini` -> `APH-Gemini-Desktop`）；
//!    - 控制面热重载：发送 `PUT /configs?force=true` 毫秒级无感生效，「还原默认」时精准剥离受控块并再次热重载。

use aph_net::PhysicalNicManager;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

pub const APH_GEMINI_PROXY_NAME: &str = "APH-Gemini-Desktop";
pub const SCRIPT_BLOCK_START: &str = "// >>> APH-GEMINI-BRIDGE-START >>>";
pub const SCRIPT_BLOCK_END: &str = "// <<< APH-GEMINI-BRIDGE-END <<<";
pub const YAML_BLOCK_START: &str = "# >>> APH-GEMINI-BRIDGE-START >>>";
pub const YAML_BLOCK_EMPTY_PROXIES_START: &str = "# >>> APH-GEMINI-BRIDGE-EMPTY-PROXIES >>>";
pub const YAML_BLOCK_EMPTY_RULES_START: &str = "# >>> APH-GEMINI-BRIDGE-EMPTY-RULES >>>";
pub const YAML_BLOCK_END: &str = "# <<< APH-GEMINI-BRIDGE-END <<<";

const BACKUP_SCRIPT_FILENAME: &str = "clash-verge-Script.js.bak";
const BACKUP_SCRIPT_NOT_EXISTED: &str = "clash-verge-Script.js.not_existed";
const BACKUP_RUNTIME_YAML_FILENAME: &str = "clash-verge-runtime.yaml.bak";

static YAML_PORT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"APH-Gemini-Desktop["']?[^}\r\n]*\bport:\s*(\d+)"#).unwrap());
static JS_PORT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"\bvar\s+__aphGeminiPort\s*=\s*(\d+)\s*;"#).unwrap());

/// Gemini Desktop 智能双模路由选择结果
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeminiRoutingMode {
    /// 模式 A：Clash / Mihomo 活跃引流中，通过进程级热桥接拉起原版官方客户端
    ClashNativeBridge,
    /// 模式 B：系统直连态或多开隔离实例，通过独立 Chromium 桌面容器直连席位端口
    ChromiumAppContainer,
}

/// Mihomo / Clash 外部控制通道端点
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClashControlEndpoint {
    NamedPipe(String),
    UnixSocket(PathBuf),
    Tcp(String),
}

impl ClashControlEndpoint {
    pub fn display_label(&self) -> String {
        match self {
            Self::NamedPipe(p) => {
                let short = p.rsplit('\\').next().unwrap_or(p);
                if short.len() > 28 {
                    format!("NamedPipe({})", &short[..28])
                } else {
                    format!("NamedPipe({short})")
                }
            }
            Self::UnixSocket(p) => format!("UnixSocket({})", p.display()),
            Self::Tcp(addr) => format!("HTTP({addr})"),
        }
    }
}

/// 操作系统代理快照
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemProxyState {
    pub enabled: bool,
    pub proxy_server: String,
    pub local_ports: Vec<u16>,
}

/// 已定位到的本机 Clash / Mihomo 配置文件路径集合
#[derive(Debug, Clone)]
pub struct ClashConfigPaths {
    pub client_name: String,
    pub data_dir: PathBuf,
    pub script_js_path: Option<PathBuf>,
    pub runtime_yaml_path: PathBuf,
    pub verge_yaml_path: Option<PathBuf>,
    pub config_yaml_path: Option<PathBuf>,
}

/// 测试与隔离探测覆盖参数（生产环境全部为 None / 默认值，单测注入隔离状态）
#[derive(Debug, Clone, Default)]
pub struct ClashProbeOverrides {
    pub system_proxy: Option<SystemProxyState>,
    pub tun_interface_up: Option<bool>,
    pub extra_pipe_candidates: Vec<String>,
    pub disable_os_pipe_enumeration: bool,
}

/// Clash / Mihomo 实时环境与引流态探测报告
#[derive(Debug, Clone)]
pub struct ClashEnvironment {
    pub installed: bool,
    pub client_name: Option<String>,
    pub paths: Option<ClashConfigPaths>,
    pub inbound_ports: Vec<u16>,
    pub secrets: Vec<String>,
    pub active_endpoint: Option<ClashControlEndpoint>,
    pub active_secret: Option<String>,
    pub controller_reachable: bool,
    pub controller_version: Option<String>,
    pub system_proxy: SystemProxyState,
    pub system_proxy_matches_clash: bool,
    pub tun_active: bool,
    pub is_actively_routing: bool,
    pub bridged_port: Option<i32>,
    pub recommended_mode: GeminiRoutingMode,
    pub summary_reason: String,
}

/// Clash 桥接写入或还原结果
#[derive(Debug, Clone)]
pub struct ClashBridgeOutcome {
    pub changed_files: bool,
    pub hot_reloaded: bool,
    pub endpoint_label: Option<String>,
    pub message: String,
}

#[derive(Debug, Default)]
struct ParsedYamlMeta {
    inbound_ports: Vec<u16>,
    secret: Option<String>,
    external_controller: Option<String>,
    external_controller_pipe: Option<String>,
    external_controller_unix: Option<String>,
    tun_enabled: bool,
    verge_tun_enabled: bool,
}

/// 探测本机 Clash Verge Rev / Clash Party / Mihomo 配置目录
pub fn discover_clash_config_paths(
    user_home: &Path,
    app_data_roaming: &Path,
    _is_macos: bool,
) -> Option<ClashConfigPaths> {
    let candidates: [(&str, PathBuf, bool); 4] = [
        (
            "Clash Verge Rev",
            app_data_roaming.join("io.github.clash-verge-rev.clash-verge-rev"),
            true,
        ),
        (
            "Clash Verge",
            app_data_roaming.join("clash-verge"),
            true,
        ),
        (
            "Mihomo Party",
            app_data_roaming.join("mihomo-party"),
            false,
        ),
        (
            "Mihomo",
            user_home.join(".config").join("mihomo"),
            false,
        ),
    ];

    for (client_name, dir, supports_verge_script) in candidates {
        if !dir.is_dir() {
            continue;
        }
        let runtime_candidates = [
            dir.join("clash-verge.yaml"),
            dir.join("work").join("config.yaml"),
            dir.join("config.yaml"),
        ];
        let Some(runtime_yaml_path) = runtime_candidates.into_iter().find(|p| p.is_file()) else {
            continue;
        };
        let verge_yaml = dir.join("verge.yaml");
        let config_yaml = dir.join("config.yaml");
        let script_js_path = if supports_verge_script {
            Some(dir.join("profiles").join("Script.js"))
        } else {
            None
        };

        return Some(ClashConfigPaths {
            client_name: client_name.to_string(),
            data_dir: dir,
            script_js_path,
            runtime_yaml_path,
            verge_yaml_path: verge_yaml.is_file().then_some(verge_yaml),
            config_yaml_path: config_yaml.is_file().then_some(config_yaml),
        });
    }
    None
}

/// 全面探测本机 Clash / Mihomo 控制面与数据面活跃引流态
pub fn probe_clash_environment(
    user_home: &Path,
    app_data_roaming: &Path,
    is_macos: bool,
    overrides: Option<&ClashProbeOverrides>,
) -> ClashEnvironment {
    let ov = overrides.cloned().unwrap_or_default();
    let system_proxy = ov
        .system_proxy
        .clone()
        .unwrap_or_else(|| read_os_system_proxy(is_macos));

    let Some(paths) = discover_clash_config_paths(user_home, app_data_roaming, is_macos) else {
        return ClashEnvironment {
            installed: false,
            client_name: None,
            paths: None,
            inbound_ports: Vec::new(),
            secrets: Vec::new(),
            active_endpoint: None,
            active_secret: None,
            controller_reachable: false,
            controller_version: None,
            system_proxy,
            system_proxy_matches_clash: false,
            tun_active: false,
            is_actively_routing: false,
            bridged_port: None,
            recommended_mode: GeminiRoutingMode::ChromiumAppContainer,
            summary_reason: "未检测到本机 Clash / Mihomo 配置，自动启用独立桌面容器直连模式".to_string(),
        };
    };

    let runtime_raw = fs::read_to_string(&paths.runtime_yaml_path).unwrap_or_default();
    let config_raw = paths
        .config_yaml_path
        .as_ref()
        .filter(|p| *p != &paths.runtime_yaml_path)
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    let verge_raw = paths
        .verge_yaml_path
        .as_ref()
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    let script_raw = paths
        .script_js_path
        .as_ref()
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();

    let meta_rt = parse_clash_yaml_metadata(&runtime_raw);
    let meta_cfg = parse_clash_yaml_metadata(&config_raw);
    let meta_verge = parse_clash_yaml_metadata(&verge_raw);

    let mut inbound_ports = Vec::new();
    for p in meta_rt
        .inbound_ports
        .iter()
        .chain(meta_cfg.inbound_ports.iter())
    {
        if *p > 0 && !inbound_ports.contains(p) {
            inbound_ports.push(*p);
        }
    }
    if inbound_ports.is_empty() {
        inbound_ports.extend([7897, 7890]);
    }

    let mut secrets = Vec::new();
    for s in [meta_rt.secret, meta_cfg.secret, meta_verge.secret]
        .into_iter()
        .flatten()
    {
        if !secrets.contains(&s) {
            secrets.push(s);
        }
    }
    if !secrets.iter().any(String::is_empty) {
        secrets.push(String::new());
    }

    // 判定当前文件是否已含有 APH Gemini 桥接端口
    let yaml_bridged_port = extract_bridged_port_from_yaml(&runtime_raw);
    let js_bridged_port = if paths.script_js_path.is_some() {
        extract_bridged_port_from_script_js(&script_raw)
    } else {
        yaml_bridged_port
    };
    let bridged_port = match (yaml_bridged_port, js_bridged_port) {
        (Some(yp), Some(jp)) if yp == jp => Some(yp),
        (Some(yp), None) if paths.script_js_path.is_none() => Some(yp),
        _ => None,
    };

    // 数据面判定 1：系统代理是否开启且端口命中 Clash 入站端口
    let system_proxy_matches_clash = system_proxy.enabled
        && system_proxy
            .local_ports
            .iter()
            .any(|sp| inbound_ports.contains(sp));

    // 数据面判定 2：Clash / Mihomo TUN 虚拟网卡是否在线
    let yaml_declares_tun = meta_rt.tun_enabled || meta_cfg.tun_enabled || meta_verge.verge_tun_enabled;
    let tun_active = ov
        .tun_interface_up
        .unwrap_or_else(|| detect_active_clash_tun_interface(yaml_declares_tun));

    // 收集候选控制端点（按优先级：Windows 命名管道 -> Unix Socket -> TCP External Controller）
    let endpoints = collect_candidate_endpoints(
        &meta_rt.external_controller_pipe.or(meta_cfg.external_controller_pipe),
        &meta_rt.external_controller_unix.or(meta_cfg.external_controller_unix),
        &meta_rt.external_controller.or(meta_cfg.external_controller),
        is_macos,
        &ov,
    );

    let mut active_endpoint = None;
    let mut active_secret = None;
    let mut controller_version = None;
    for ep in &endpoints {
        if let Some((ver, used_secret)) = probe_mihomo_version(ep, &secrets) {
            active_endpoint = Some(ep.clone());
            active_secret = Some(used_secret);
            controller_version = Some(ver);
            break;
        }
    }

    let controller_reachable = active_endpoint.is_some();
    let data_plane_active = system_proxy_matches_clash || tun_active;
    let is_actively_routing = controller_reachable && data_plane_active;
    let recommended_mode = if is_actively_routing {
        GeminiRoutingMode::ClashNativeBridge
    } else {
        GeminiRoutingMode::ChromiumAppContainer
    };

    let client_label = paths.client_name.clone();
    let summary_reason = if is_actively_routing {
        let via = match (system_proxy_matches_clash, tun_active) {
            (true, true) => "系统代理 + TUN 双在线",
            (true, false) => "系统代理已指向 Clash",
            (false, true) => "TUN 虚拟网卡在线",
            (false, false) => "在线",
        };
        format!(
            "检测到 {client_label} 活跃引流中（{via}），采用进程级无损热桥接拉起原版 Gemini 客户端"
        )
    } else if controller_reachable && !data_plane_active {
        format!(
            "检测到 {client_label} 后台驻留但系统代理与 TUN 均处于关闭态（纯直连桌面），自动切换独立桌面容器直连以免裸奔"
        )
    } else {
        format!(
            "{client_label} 当前未运行控制内核，自动启用独立桌面容器直连模式"
        )
    };

    ClashEnvironment {
        installed: true,
        client_name: Some(client_label),
        paths: Some(paths),
        inbound_ports,
        secrets,
        active_endpoint,
        active_secret,
        controller_reachable,
        controller_version,
        system_proxy,
        system_proxy_matches_clash,
        tun_active,
        is_actively_routing,
        bridged_port,
        recommended_mode,
        summary_reason,
    }
}

/// 启用或更新 Clash / Mihomo 进程级无损热桥接，并触发 `PUT /configs?force=true` 热重载
pub fn apply_clash_gemini_bridge(
    env: &ClashEnvironment,
    backup_dir: &Path,
    local_port: i32,
    is_macos: bool,
) -> Result<ClashBridgeOutcome, String> {
    let Some(ref paths) = env.paths else {
        return Err("未找到 Clash / Mihomo 配置目录".to_string());
    };
    fs::create_dir_all(backup_dir).map_err(|e| format!("创建桥接备份目录失败: {e}"))?;

    let mut changed_files = false;
    let mut script_rollback: Option<(PathBuf, Option<String>)> = None;
    let mut yaml_rollback: Option<String> = None;
    let mut created_backups: Vec<PathBuf> = Vec::new();

    // 1. 幂等备份并写入 Clash Verge 全局扩展脚本 profiles/Script.js（防订阅更新覆盖）
    if let Some(ref script_path) = paths.script_js_path {
        if let Some(parent) = script_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建 profiles 目录失败: {e}"))?;
        }
        let bak_script = backup_dir.join(BACKUP_SCRIPT_FILENAME);
        let marker_not_existed = backup_dir.join(BACKUP_SCRIPT_NOT_EXISTED);
        let existed = script_path.is_file();
        let raw_js = if existed {
            fs::read_to_string(script_path).map_err(|e| format!("读取 Script.js 失败: {e}"))?
        } else {
            String::new()
        };

        if !raw_js.contains(SCRIPT_BLOCK_START) && !bak_script.exists() && !marker_not_existed.exists() {
            if existed {
                fs::write(&bak_script, &raw_js)
                    .map_err(|e| format!("备份原始 Script.js 失败: {e}"))?;
                created_backups.push(bak_script);
            } else {
                fs::write(&marker_not_existed, b"1")
                    .map_err(|e| format!("记录 Script.js 初始状态失败: {e}"))?;
                created_backups.push(marker_not_existed);
            }
        }

        let patched_js = patch_clash_script_js(&raw_js, local_port, is_macos);
        if patched_js != raw_js || !existed {
            script_rollback = Some((script_path.clone(), if existed { Some(raw_js) } else { None }));
            atomic_write_text(script_path, &patched_js)
                .map_err(|e| format!("写入 Script.js 失败: {e}"))?;
            changed_files = true;
        }
    }

    // 2. 幂等备份并写入运行时合成配置 clash-verge.yaml / config.yaml
    let raw_yaml = fs::read_to_string(&paths.runtime_yaml_path)
        .map_err(|e| format!("读取 {} 失败: {e}", paths.runtime_yaml_path.display()))?;
    let bak_yaml = backup_dir.join(BACKUP_RUNTIME_YAML_FILENAME);
    if !has_yaml_bridge_markers(&raw_yaml) && !bak_yaml.exists() {
        fs::write(&bak_yaml, &raw_yaml)
            .map_err(|e| format!("备份原始运行时 YAML 失败: {e}"))?;
        created_backups.push(bak_yaml);
    }

    let patched_yaml = patch_clash_runtime_yaml(&raw_yaml, local_port, is_macos);
    if patched_yaml != raw_yaml {
        yaml_rollback = Some(raw_yaml);
        if let Err(e) = atomic_write_text(&paths.runtime_yaml_path, &patched_yaml) {
            rollback_bridge_writes(
                script_rollback.as_ref(),
                None,
                &paths.runtime_yaml_path,
                &created_backups,
            );
            return Err(format!("写入运行时 YAML 失败: {e}"));
        }
        changed_files = true;
    }

    // 3. 若 Mihomo 控制面在线，立即触发 PUT /configs?force=true 热重载（自动兼容 SAFE_PATHS 沙箱 payload 直推；失败则事务回滚）
    let mut hot_reloaded = false;
    let mut endpoint_label = None;
    if let Some(ref ep) = env.active_endpoint {
        endpoint_label = Some(ep.display_label());
        let mut try_secrets = Vec::new();
        if let Some(ref s) = env.active_secret {
            try_secrets.push(s.clone());
        }
        for s in &env.secrets {
            if !try_secrets.contains(s) {
                try_secrets.push(s.clone());
            }
        }
        if let Err(e) = reload_mihomo_configs_with_payload(
            ep,
            &try_secrets,
            &paths.runtime_yaml_path,
            Some(&patched_yaml),
        ) {
            rollback_bridge_writes(
                script_rollback.as_ref(),
                yaml_rollback.as_deref(),
                &paths.runtime_yaml_path,
                &created_backups,
            );
            return Err(e);
        }
        hot_reloaded = true;
    }

    let client_name = paths.client_name.as_str();
    let message = if hot_reloaded {
        format!(
            "已通过 {} 无损热桥接 {client_name}（Gemini.exe -> 127.0.0.1:{local_port}，含防环路直连守卫）",
            endpoint_label.as_deref().unwrap_or("控制通道")
        )
    } else {
        format!(
            "已写入 {client_name} 进程分流桥接配置（127.0.0.1:{local_port}），{client_name} 启动后自动生效"
        )
    };

    Ok(ClashBridgeOutcome {
        changed_files,
        hot_reloaded,
        endpoint_label,
        message,
    })
}

/// 一键无损撤回 Clash / Mihomo 中的 APH Gemini 受控块并热重载恢复
pub fn restore_clash_gemini_bridge(
    user_home: &Path,
    app_data_roaming: &Path,
    backup_dir: &Path,
    is_macos: bool,
    overrides: Option<&ClashProbeOverrides>,
) -> Result<ClashBridgeOutcome, String> {
    let env = probe_clash_environment(user_home, app_data_roaming, is_macos, overrides);
    let Some(ref paths) = env.paths else {
        cleanup_bridge_backups(backup_dir);
        return Ok(ClashBridgeOutcome {
            changed_files: false,
            hot_reloaded: false,
            endpoint_label: None,
            message: "未检测到 Clash 配置目录，无需还原".to_string(),
        });
    };

    let mut changed_files = false;
    let marker_not_existed = backup_dir.join(BACKUP_SCRIPT_NOT_EXISTED);

    if let Some(ref script_path) = paths.script_js_path {
        if script_path.is_file() {
            let raw_js = fs::read_to_string(script_path)
                .map_err(|e| format!("读取 Script.js 失败: {e}"))?;
            if raw_js.contains(SCRIPT_BLOCK_START) {
                let stripped = strip_clash_script_js(&raw_js);
                if stripped.trim().is_empty() && marker_not_existed.is_file() {
                    let _ = fs::remove_file(script_path);
                } else {
                    atomic_write_text(script_path, &stripped)
                        .map_err(|e| format!("还原 Script.js 失败: {e}"))?;
                }
                changed_files = true;
            }
        }
    }

    let mut restored_yaml_for_reload: Option<String> = None;
    if paths.runtime_yaml_path.is_file() {
        let raw_yaml = fs::read_to_string(&paths.runtime_yaml_path)
            .map_err(|e| format!("读取运行时 YAML 失败: {e}"))?;
        if has_yaml_bridge_markers(&raw_yaml) {
            let stripped = strip_clash_runtime_yaml(&raw_yaml);
            atomic_write_text(&paths.runtime_yaml_path, &stripped)
                .map_err(|e| format!("还原运行时 YAML 失败: {e}"))?;
            restored_yaml_for_reload = Some(stripped);
            changed_files = true;
        }
    }

    cleanup_bridge_backups(backup_dir);

    let mut hot_reloaded = false;
    let mut endpoint_label = None;
    if changed_files {
        if let Some(ref ep) = env.active_endpoint {
            endpoint_label = Some(ep.display_label());
            let mut try_secrets = Vec::new();
            if let Some(ref s) = env.active_secret {
                try_secrets.push(s.clone());
            }
            for s in &env.secrets {
                if !try_secrets.contains(s) {
                    try_secrets.push(s.clone());
                }
            }
            if reload_mihomo_configs_with_payload(
                ep,
                &try_secrets,
                &paths.runtime_yaml_path,
                restored_yaml_for_reload.as_deref(),
            )
            .is_ok()
            {
                hot_reloaded = true;
            }
        }
    }

    let message = if changed_files && hot_reloaded {
        format!(
            "已无损撤回 {} 中的 Gemini 桥接规则并完成热重载还原",
            paths.client_name
        )
    } else if changed_files {
        format!("已无损撤回 {} 中的 Gemini 桥接配置", paths.client_name)
    } else {
        "Clash 配置未含托管块，保持原样".to_string()
    };

    Ok(ClashBridgeOutcome {
        changed_files,
        hot_reloaded,
        endpoint_label,
        message,
    })
}

fn cleanup_bridge_backups(backup_dir: &Path) {
    let _ = fs::remove_file(backup_dir.join(BACKUP_SCRIPT_FILENAME));
    let _ = fs::remove_file(backup_dir.join(BACKUP_SCRIPT_NOT_EXISTED));
    let _ = fs::remove_file(backup_dir.join(BACKUP_RUNTIME_YAML_FILENAME));
}

fn rollback_bridge_writes(
    script_rollback: Option<&(PathBuf, Option<String>)>,
    yaml_rollback: Option<&str>,
    runtime_yaml_path: &Path,
    created_backups: &[PathBuf],
) {
    if let Some((script_path, prev_opt)) = script_rollback {
        match prev_opt {
            Some(prev_js) => {
                let _ = atomic_write_text(script_path, prev_js);
            }
            None => {
                let _ = fs::remove_file(script_path);
            }
        }
    }
    if let Some(prev_yaml) = yaml_rollback {
        let _ = atomic_write_text(runtime_yaml_path, prev_yaml);
    }
    for bak in created_backups {
        let _ = fs::remove_file(bak);
    }
}

/// 幂等向 Clash Verge `profiles/Script.js` 注入 `APH-Gemini-Desktop` 节点与置顶防环路/进程分流规则
pub fn patch_clash_script_js(raw: &str, local_port: i32, is_macos: bool) -> String {
    let nl = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let cleaned = strip_clash_script_js(raw);

    let rules_js = if is_macos {
        [
            "\"PROCESS-NAME,AgentProxyHub,DIRECT\"",
            "\"PROCESS-NAME,sing-box,DIRECT\"",
            "\"PROCESS-NAME,Gemini,APH-Gemini-Desktop\"",
        ]
        .join(", ")
    } else {
        [
            "\"PROCESS-NAME,AgentProxyHub.exe,DIRECT\"",
            "\"PROCESS-NAME,sing-box.exe,DIRECT\"",
            "\"PROCESS-NAME,Gemini.exe,APH-Gemini-Desktop\"",
            "\"PROCESS-NAME,GeminiAppLauncher.exe,APH-Gemini-Desktop\"",
        ]
        .join(", ")
    };

    let block_lines = [
        SCRIPT_BLOCK_START.to_string(),
        format!("var __aphGeminiPort = {local_port};"),
        "var __aphOrigMain = typeof main === \"function\" ? main : function (cfg) { return cfg; };".to_string(),
        "var main = function (config, profileName) {".to_string(),
        "  var out = __aphOrigMain(config, profileName) || config || {};".to_string(),
        format!("  var proxyName = \"{APH_GEMINI_PROXY_NAME}\";"),
        "  var proxies = Array.isArray(out.proxies) ? out.proxies.filter(function (p) { return p && p.name !== proxyName; }) : [];".to_string(),
        "  proxies.unshift({ name: proxyName, type: \"http\", server: \"127.0.0.1\", port: __aphGeminiPort });".to_string(),
        "  out.proxies = proxies;".to_string(),
        "  var managedKeys = { \"PROCESS-NAME,AGENTPROXYHUB.EXE\": 1, \"PROCESS-NAME,SING-BOX.EXE\": 1, \"PROCESS-NAME,AGENTPROXYHUB\": 1, \"PROCESS-NAME,SING-BOX\": 1, \"PROCESS-NAME,GEMINI.EXE\": 1, \"PROCESS-NAME,GEMINIAPPLAUNCHER.EXE\": 1, \"PROCESS-NAME,GEMINI\": 1 };".to_string(),
        "  var rules = Array.isArray(out.rules) ? out.rules.filter(function (r) {".to_string(),
        "    if (typeof r !== \"string\") return true;".to_string(),
        "    var segs = r.split(\",\");".to_string(),
        "    if (segs.length < 2) return true;".to_string(),
        "    var k = (segs[0].trim() + \",\" + segs[1].trim()).toUpperCase();".to_string(),
        "    return !managedKeys[k] && r.indexOf(proxyName) === -1;".to_string(),
        "  }) : [];".to_string(),
        format!("  out.rules = [{rules_js}].concat(rules);"),
        "  return out;".to_string(),
        "};".to_string(),
        SCRIPT_BLOCK_END.to_string(),
    ];
    let block = block_lines.join(nl);

    if cleaned.is_empty() {
        format!("{block}{nl}")
    } else if cleaned.ends_with('\n') {
        format!("{cleaned}{nl}{block}{nl}")
    } else {
        format!("{cleaned}{nl}{nl}{block}{nl}")
    }
}

/// 从 `Script.js` 中精确剥离 APH 受控块，字节级恢复原文件内容
pub fn strip_clash_script_js(raw: &str) -> String {
    let Some(start_idx) = raw.find(SCRIPT_BLOCK_START) else {
        return raw.to_string();
    };
    let Some(rel_end) = raw[start_idx..].find(SCRIPT_BLOCK_END) else {
        return raw.to_string();
    };
    let mut after_idx = start_idx + rel_end + SCRIPT_BLOCK_END.len();
    if raw[after_idx..].starts_with("\r\n") {
        after_idx += 2;
    } else if raw[after_idx..].starts_with('\n') {
        after_idx += 1;
    }

    let mut before = &raw[..start_idx];
    // 消除注入时在原文件末尾与受控块之间附加的单个空行分隔符
    if before.ends_with("\r\n\r\n") {
        before = &before[..before.len() - 2];
    } else if before.ends_with("\n\n") {
        before = &before[..before.len() - 1];
    }

    let after = &raw[after_idx..];
    if before.is_empty() && after.is_empty() {
        String::new()
    } else {
        format!("{before}{after}")
    }
}

/// 提取 `Script.js` 受控块中当前配置的本地端口号
pub fn extract_bridged_port_from_script_js(raw: &str) -> Option<i32> {
    let start = raw.find(SCRIPT_BLOCK_START)?;
    let end = raw[start..].find(SCRIPT_BLOCK_END)? + start;
    let slice = &raw[start..end];
    JS_PORT_RE
        .captures(slice)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i32>().ok())
}

fn has_yaml_bridge_markers(raw: &str) -> bool {
    raw.contains(YAML_BLOCK_START)
        || raw.contains(YAML_BLOCK_EMPTY_PROXIES_START)
        || raw.contains(YAML_BLOCK_EMPTY_RULES_START)
}

/// 提取运行时 YAML 受控块中当前配置的 `APH-Gemini-Desktop` 端口号
pub fn extract_bridged_port_from_yaml(raw: &str) -> Option<i32> {
    if !has_yaml_bridge_markers(raw) {
        return None;
    }
    YAML_PORT_RE
        .captures(raw)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i32>().ok())
}

/// 幂等向 Clash / Mihomo 运行时 YAML 注入 `APH-Gemini-Desktop` 节点与置顶防环路/进程分流规则
pub fn patch_clash_runtime_yaml(raw: &str, local_port: i32, is_macos: bool) -> String {
    let nl = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let cleaned = strip_clash_runtime_yaml(raw);
    let had_trailing_nl = cleaned.ends_with('\n');
    let lines: Vec<&str> = cleaned
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    // split('\n') 在末尾有 '\n' 时最后一个元素为空串，先弹出并在结尾按原样还原
    let mut src_lines = lines;
    if had_trailing_nl && src_lines.last() == Some(&"") {
        src_lines.pop();
    }

    let proxy_entry = format!(
        "- {{ name: \"{APH_GEMINI_PROXY_NAME}\", type: http, server: 127.0.0.1, port: {local_port} }}"
    );
    let rule_entries: Vec<String> = if is_macos {
        vec![
            "- PROCESS-NAME,AgentProxyHub,DIRECT".to_string(),
            "- PROCESS-NAME,sing-box,DIRECT".to_string(),
            format!("- PROCESS-NAME,Gemini,{APH_GEMINI_PROXY_NAME}"),
        ]
    } else {
        vec![
            "- PROCESS-NAME,AgentProxyHub.exe,DIRECT".to_string(),
            "- PROCESS-NAME,sing-box.exe,DIRECT".to_string(),
            format!("- PROCESS-NAME,Gemini.exe,{APH_GEMINI_PROXY_NAME}"),
            format!("- PROCESS-NAME,GeminiAppLauncher.exe,{APH_GEMINI_PROXY_NAME}"),
        ]
    };

    let mut out: Vec<String> = Vec::with_capacity(src_lines.len() + 14);
    let mut injected_proxies = false;
    let mut injected_rules = false;

    for (idx, &line) in src_lines.iter().enumerate() {
        if !injected_proxies && is_top_level_yaml_key(line, "proxies") {
            let after_colon = line["proxies:".len()..].trim();
            if after_colon == "[]" || after_colon.starts_with("[] ") || after_colon.starts_with("[]#") {
                out.push("proxies:".to_string());
                out.push(YAML_BLOCK_EMPTY_PROXIES_START.to_string());
                out.push(proxy_entry.clone());
                out.push(YAML_BLOCK_END.to_string());
            } else {
                let indent = detect_yaml_list_indent(&src_lines[idx + 1..]);
                out.push(line.to_string());
                out.push(format!("{indent}{YAML_BLOCK_START}"));
                out.push(format!("{indent}{proxy_entry}"));
                out.push(format!("{indent}{YAML_BLOCK_END}"));
            }
            injected_proxies = true;
            continue;
        }

        if !injected_rules && is_top_level_yaml_key(line, "rules") {
            let after_colon = line["rules:".len()..].trim();
            if after_colon == "[]" || after_colon.starts_with("[] ") || after_colon.starts_with("[]#") {
                out.push("rules:".to_string());
                out.push(YAML_BLOCK_EMPTY_RULES_START.to_string());
                for r in &rule_entries {
                    out.push(r.clone());
                }
                out.push(YAML_BLOCK_END.to_string());
            } else {
                let indent = detect_yaml_list_indent(&src_lines[idx + 1..]);
                out.push(line.to_string());
                out.push(format!("{indent}{YAML_BLOCK_START}"));
                for r in &rule_entries {
                    out.push(format!("{indent}{r}"));
                }
                out.push(format!("{indent}{YAML_BLOCK_END}"));
            }
            injected_rules = true;
            continue;
        }

        out.push(line.to_string());
    }

    if !injected_proxies {
        out.push(YAML_BLOCK_START.to_string());
        out.push("proxies:".to_string());
        out.push(proxy_entry);
        out.push(YAML_BLOCK_END.to_string());
    }
    if !injected_rules {
        out.push(YAML_BLOCK_START.to_string());
        out.push("rules:".to_string());
        for r in &rule_entries {
            out.push(r.clone());
        }
        out.push(YAML_BLOCK_END.to_string());
    }

    let mut joined = out.join(nl);
    if had_trailing_nl || raw.is_empty() {
        joined.push_str(nl);
    }
    joined
}

/// 从 Clash / Mihomo 运行时 YAML 中精确剥离所有 APH 受控块，字节级恢复原内容
pub fn strip_clash_runtime_yaml(raw: &str) -> String {
    if !has_yaml_bridge_markers(raw) {
        return raw.to_string();
    }
    let nl = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let had_trailing_nl = raw.ends_with('\n');
    let mut src_lines: Vec<&str> = raw
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if had_trailing_nl && src_lines.last() == Some(&"") {
        src_lines.pop();
    }

    let mut out: Vec<String> = Vec::with_capacity(src_lines.len());
    let mut in_block = false;
    for line in src_lines {
        let trimmed = line.trim();
        if !in_block {
            if trimmed == YAML_BLOCK_EMPTY_PROXIES_START {
                if out.last().is_some_and(|prev| prev.trim() == "proxies:") {
                    out.pop();
                    out.push("proxies: []".to_string());
                }
                in_block = true;
                continue;
            }
            if trimmed == YAML_BLOCK_EMPTY_RULES_START {
                if out.last().is_some_and(|prev| prev.trim() == "rules:") {
                    out.pop();
                    out.push("rules: []".to_string());
                }
                in_block = true;
                continue;
            }
            if trimmed == YAML_BLOCK_START {
                in_block = true;
                continue;
            }
            out.push(line.to_string());
        } else if trimmed == YAML_BLOCK_END {
            in_block = false;
        }
    }

    let mut joined = out.join(nl);
    if had_trailing_nl && !joined.is_empty() {
        joined.push_str(nl);
    }
    joined
}

fn is_top_level_yaml_key(line: &str, key: &str) -> bool {
    if line.starts_with(' ') || line.starts_with('\t') || line.starts_with('#') {
        return false;
    }
    let Some(rest) = line.strip_prefix(key) else {
        return false;
    };
    let Some(after_colon) = rest.strip_prefix(':') else {
        return false;
    };
    let trimmed = after_colon.trim();
    trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("[]")
}

fn detect_yaml_list_indent<'a>(following_lines: &[&'a str]) -> &'a str {
    for &line in following_lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("- ") || trimmed == "-" {
            let ws_len = line.len() - line.trim_start().len();
            return &line[..ws_len];
        }
        // 遇到了下一个顶层键或非列表结构，使用 Clash Verge 默认 0 缩进
        break;
    }
    ""
}

fn parse_clash_yaml_metadata(raw: &str) -> ParsedYamlMeta {
    let mut meta = ParsedYamlMeta::default();
    let mut in_tun_block = false;

    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let is_indented = line.starts_with(' ') || line.starts_with('\t');
        if !is_indented {
            in_tun_block = is_top_level_yaml_key(line, "tun");
            if in_tun_block {
                continue;
            }
            if let Some((k, v)) = split_yaml_kv(trimmed) {
                match k {
                    "mixed-port" | "port" | "socks-port" | "redir-port" | "tproxy-port" => {
                        if let Ok(p) = v.parse::<u16>() {
                            if p > 0 && !meta.inbound_ports.contains(&p) {
                                meta.inbound_ports.push(p);
                            }
                        }
                    }
                    "secret" => {
                        meta.secret = Some(v.to_string());
                    }
                    "external-controller" => {
                        if let Some(norm) = normalize_controller_tcp_addr(v) {
                            meta.external_controller = Some(norm);
                        }
                    }
                    "external-controller-pipe" => {
                        if !v.is_empty() {
                            meta.external_controller_pipe = Some(v.to_string());
                        }
                    }
                    "external-controller-unix" => {
                        if !v.is_empty() {
                            meta.external_controller_unix = Some(v.to_string());
                        }
                    }
                    "enable_tun_mode" => {
                        meta.verge_tun_enabled = v.eq_ignore_ascii_case("true");
                    }
                    _ => {}
                }
            }
        } else if in_tun_block {
            if let Some((k, v)) = split_yaml_kv(trimmed) {
                if k == "enable" && v.eq_ignore_ascii_case("true") {
                    meta.tun_enabled = true;
                }
            }
        }
    }

    meta
}

fn split_yaml_kv(trimmed: &str) -> Option<(&str, &str)> {
    let (k, rest) = trimmed.split_once(':')?;
    let key = k.trim();
    let mut val = rest.trim();
    if let Some(stripped) = val
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| val.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
    {
        return Some((key, stripped));
    }
    if let Some((before_comment, _)) = val.split_once(" #") {
        val = before_comment.trim();
    }
    Some((key, val))
}

fn normalize_controller_tcp_addr(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(port_only) = s.strip_prefix(':') {
        if port_only.parse::<u16>().is_ok() {
            return Some(format!("127.0.0.1:{port_only}"));
        }
    }
    if let Some(port_part) = s.strip_prefix("0.0.0.0:") {
        if port_part.parse::<u16>().is_ok() {
            return Some(format!("127.0.0.1:{port_part}"));
        }
    }
    if let Some(port_part) = s.strip_prefix("[::]:") {
        if port_part.parse::<u16>().is_ok() {
            return Some(format!("127.0.0.1:{port_part}"));
        }
    }
    Some(s.to_string())
}

/// 解析 Windows 注册表 `ProxyServer` 字符串中的本机环回监听端口列表。
/// 支持 `127.0.0.1:7897`、`http://127.0.0.1:7897`、`http=127.0.0.1:7897;https=127.0.0.1:7897;socks=127.0.0.1:7890` 等全部格式。
pub fn parse_windows_proxy_server_ports(proxy_server: &str) -> Vec<u16> {
    let mut ports = Vec::new();
    for part in proxy_server.split([';', ',', ' ']) {
        let seg = part.trim();
        if seg.is_empty() {
            continue;
        }
        let value = seg.split_once('=').map(|(_, v)| v.trim()).unwrap_or(seg);
        let stripped = value
            .strip_prefix("http://")
            .or_else(|| value.strip_prefix("https://"))
            .or_else(|| value.strip_prefix("socks5://"))
            .or_else(|| value.strip_prefix("socks5h://"))
            .or_else(|| value.strip_prefix("socks://"))
            .unwrap_or(value);
        let host_port = stripped.split('/').next().unwrap_or(stripped);
        let (host, port_str) = if let Some(rest) = host_port.strip_prefix("[::1]:") {
            ("::1", rest)
        } else if let Some((h, p)) = host_port.rsplit_once(':') {
            (h.trim(), p.trim())
        } else {
            continue;
        };
        let is_local = host.eq_ignore_ascii_case("127.0.0.1")
            || host.eq_ignore_ascii_case("localhost")
            || host == "::1"
            || host == "0.0.0.0";
        if is_local {
            if let Ok(p) = port_str.parse::<u16>() {
                if p > 0 && !ports.contains(&p) {
                    ports.push(p);
                }
            }
        }
    }
    ports
}

/// 解析 macOS `scutil --proxy` 标准输出为 `SystemProxyState`
pub fn parse_macos_scutil_proxy(output: &str) -> SystemProxyState {
    let mut http_en = false;
    let mut https_en = false;
    let mut socks_en = false;
    let mut http_host = String::new();
    let mut https_host = String::new();
    let mut socks_host = String::new();
    let mut http_port: Option<u16> = None;
    let mut https_port: Option<u16> = None;
    let mut socks_port: Option<u16> = None;

    for line in output.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "HTTPEnable" => http_en = val == "1",
            "HTTPSEnable" => https_en = val == "1",
            "SOCKSEnable" => socks_en = val == "1",
            "HTTPProxy" => http_host = val.to_string(),
            "HTTPSProxy" => https_host = val.to_string(),
            "SOCKSProxy" => socks_host = val.to_string(),
            "HTTPPort" => http_port = val.parse().ok(),
            "HTTPSPort" => https_port = val.parse().ok(),
            "SOCKSPort" => socks_port = val.parse().ok(),
            _ => {}
        }
    }

    let is_local = |h: &str| {
        h.eq_ignore_ascii_case("127.0.0.1") || h.eq_ignore_ascii_case("localhost") || h == "::1"
    };

    let mut ports = Vec::new();
    let mut parts = Vec::new();
    if http_en {
        if let Some(p) = http_port.filter(|&p| p > 0 && is_local(&http_host)) {
            if !ports.contains(&p) {
                ports.push(p);
            }
            parts.push(format!("{http_host}:{p}"));
        }
    }
    if https_en {
        if let Some(p) = https_port.filter(|&p| p > 0 && is_local(&https_host)) {
            if !ports.contains(&p) {
                ports.push(p);
            }
            parts.push(format!("{https_host}:{p}"));
        }
    }
    if socks_en {
        if let Some(p) = socks_port.filter(|&p| p > 0 && is_local(&socks_host)) {
            if !ports.contains(&p) {
                ports.push(p);
            }
            parts.push(format!("{socks_host}:{p}"));
        }
    }

    SystemProxyState {
        enabled: (http_en || https_en || socks_en) && !ports.is_empty(),
        proxy_server: parts.join(";"),
        local_ports: ports,
    }
}

fn read_os_system_proxy(is_macos: bool) -> SystemProxyState {
    if is_macos {
        #[cfg(target_os = "macos")]
        {
            if let Ok(out) = std::process::Command::new("scutil").arg("--proxy").output() {
                if out.status.success() {
                    let text = String::from_utf8_lossy(&out.stdout);
                    return parse_macos_scutil_proxy(&text);
                }
            }
        }
        return SystemProxyState::default();
    }

    #[cfg(windows)]
    {
        read_windows_registry_proxy()
    }
    #[cfg(not(windows))]
    {
        SystemProxyState::default()
    }
}

#[cfg(windows)]
fn read_windows_registry_proxy() -> SystemProxyState {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
        REG_EXPAND_SZ, REG_SZ,
    };

    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\0"
        .encode_utf16()
        .collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc != 0 || hkey.is_null() {
        return SystemProxyState::default();
    }

    let enable_name: Vec<u16> = "ProxyEnable\0".encode_utf16().collect();
    let mut reg_type: u32 = 0;
    let mut dword_buf = [0u8; 4];
    let mut dword_len: u32 = 4;
    let enabled = unsafe {
        RegQueryValueExW(
            hkey,
            enable_name.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            dword_buf.as_mut_ptr(),
            &mut dword_len,
        ) == 0
            && reg_type == REG_DWORD
            && u32::from_le_bytes(dword_buf) != 0
    };

    let server_name: Vec<u16> = "ProxyServer\0".encode_utf16().collect();
    let mut str_type: u32 = 0;
    let mut byte_len: u32 = 0;
    let mut proxy_server = String::new();
    let query_len_rc = unsafe {
        RegQueryValueExW(
            hkey,
            server_name.as_ptr(),
            std::ptr::null_mut(),
            &mut str_type,
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if query_len_rc == 0
        && (str_type == REG_SZ || str_type == REG_EXPAND_SZ)
        && byte_len > 0
        && byte_len <= 4096
    {
        let mut buf = vec![0u8; byte_len as usize];
        if unsafe {
            RegQueryValueExW(
                hkey,
                server_name.as_ptr(),
                std::ptr::null_mut(),
                &mut str_type,
                buf.as_mut_ptr(),
                &mut byte_len,
            )
        } == 0
        {
            let u16_slice: Vec<u16> = buf[..(byte_len as usize & !1)]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&ch| ch != 0)
                .collect();
            proxy_server = String::from_utf16_lossy(&u16_slice).trim().to_string();
        }
    }

    unsafe {
        RegCloseKey(hkey);
    }

    let local_ports = parse_windows_proxy_server_ports(&proxy_server);
    SystemProxyState {
        enabled,
        proxy_server,
        local_ports,
    }
}

fn detect_active_clash_tun_interface(yaml_declares_tun: bool) -> bool {
    let adapters = PhysicalNicManager::new(None).get_adapters();
    for a in adapters {
        if !a.status.eq_ignore_ascii_case("Up") || !a.is_virtual_or_tunnel {
            continue;
        }
        let hay = format!("{} {}", a.name, a.description).to_ascii_lowercase();
        let explicit_clash = hay.contains("mihomo")
            || hay.contains("clash")
            || hay.contains("flclash")
            || hay.contains("verge")
            || hay.contains("meta");
        if explicit_clash {
            return true;
        }
        if yaml_declares_tun && (hay.contains("wintun") || hay.starts_with("utun")) {
            return true;
        }
    }
    false
}

fn collect_candidate_endpoints(
    yaml_pipe: &Option<String>,
    yaml_unix: &Option<String>,
    yaml_tcp: &Option<String>,
    is_macos: bool,
    ov: &ClashProbeOverrides,
) -> Vec<ClashControlEndpoint> {
    let mut list = Vec::new();
    let mut seen = HashSet::new();

    // 1. 测试或外部显式附加管道
    for p in &ov.extra_pipe_candidates {
        if seen.insert(p.to_ascii_lowercase()) {
            list.push(ClashControlEndpoint::NamedPipe(p.clone()));
        }
    }

    // 2. Windows 实时枚举 \\.\pipe\verge-mihomo-*（优先于 yaml 中的静态 pipe 名，防止 alpha/production 命名差异）
    if !is_macos && !ov.disable_os_pipe_enumeration {
        for p in enumerate_windows_mihomo_pipes() {
            if seen.insert(p.to_ascii_lowercase()) {
                list.push(ClashControlEndpoint::NamedPipe(p));
            }
        }
    }

    if !is_macos {
        if let Some(p) = yaml_pipe.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if seen.insert(p.to_ascii_lowercase()) {
                list.push(ClashControlEndpoint::NamedPipe(p.to_string()));
            }
        }
    }

    // 3. macOS / Unix Domain Socket
    if is_macos || cfg!(unix) {
        if let Some(u) = yaml_unix.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let pb = PathBuf::from(u);
            if pb.exists() {
                list.push(ClashControlEndpoint::UnixSocket(pb));
            }
        }
        if !ov.disable_os_pipe_enumeration {
            if let Ok(entries) = fs::read_dir("/tmp") {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if (name.starts_with("verge-mihomo") || name.starts_with("mihomo"))
                        && name.ends_with(".sock")
                    {
                        list.push(ClashControlEndpoint::UnixSocket(entry.path()));
                    }
                }
            }
        }
    }

    // 4. TCP External Controller（仅限本机环回地址，拒绝连接外部远端控制器）
    if let Some(addr) = yaml_tcp.as_deref().filter(|a| is_loopback_controller_addr(a)) {
        list.push(ClashControlEndpoint::Tcp(addr.to_string()));
    } else if !ov.disable_os_pipe_enumeration {
        for fallback in ["127.0.0.1:9097", "127.0.0.1:9090"] {
            list.push(ClashControlEndpoint::Tcp(fallback.to_string()));
        }
    }

    list
}

fn is_loopback_controller_addr(addr: &str) -> bool {
    addr.starts_with("127.0.0.1:")
        || addr.starts_with("localhost:")
        || addr.starts_with("[::1]:")
}

#[cfg(windows)]
pub fn enumerate_windows_mihomo_pipes() -> Vec<String> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindFirstFileW, FindNextFileW, WIN32_FIND_DATAW,
    };

    let pattern: Vec<u16> = "\\\\.\\pipe\\*mihomo*\0".encode_utf16().collect();
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let handle = unsafe { FindFirstFileW(pattern.as_ptr(), &mut data) };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Vec::new();
    }

    let mut pipes = Vec::new();
    loop {
        let len = data
            .cFileName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(data.cFileName.len());
        if len > 0 {
            let name = String::from_utf16_lossy(&data.cFileName[..len]);
            let lower = name.to_ascii_lowercase();
            if lower.contains("mihomo") && !lower.contains("service-ipc") {
                pipes.push(format!(r"\\.\pipe\{name}"));
            }
        }
        if unsafe { FindNextFileW(handle, &mut data) } == 0 {
            break;
        }
    }
    unsafe {
        let _ = FindClose(handle);
    }

    // 排序：verge-mihomo-production-* 优先，其次 verge-mihomo-*，其余随后
    pipes.sort_by_key(|p| {
        let l = p.to_ascii_lowercase();
        if l.contains("verge-mihomo-production") {
            0
        } else if l.contains("verge-mihomo") {
            1
        } else {
            2
        }
    });
    pipes
}

#[cfg(not(windows))]
pub fn enumerate_windows_mihomo_pipes() -> Vec<String> {
    Vec::new()
}

struct RawHttpResponse {
    status_code: u16,
    body: String,
}

fn probe_mihomo_version(
    endpoint: &ClashControlEndpoint,
    secrets: &[String],
) -> Option<(String, String)> {
    let candidates: Vec<String> = if secrets.is_empty() {
        vec![String::new()]
    } else {
        secrets.to_vec()
    };

    for secret in candidates {
        let Ok(resp) = send_controller_http_request(
            endpoint,
            "GET",
            "/version",
            &secret,
            None,
            Duration::from_millis(750),
        ) else {
            // 连接本身不可达，无需换 secret 重试同一离线端点
            return None;
        };
        if resp.status_code == 401 || resp.status_code == 403 {
            continue;
        }
        if resp.status_code == 200 {
            if let Ok(v) = serde_json::from_str::<Value>(&resp.body) {
                if let Some(ver) = v.get("version").and_then(Value::as_str) {
                    return Some((ver.to_string(), secret));
                }
            }
        }
    }
    None
}

/// 向 Mihomo 控制面发送 `PUT /configs?force=true` 触发毫秒级配置热重载：
/// 1) 优先按 `{"path": "..."}` 轻量路径方式重载；
/// 2) 当遇到 Mihomo v1.19.6+ / Clash Verge Service 的 `SAFE_PATHS` 沙箱拒绝（HTTP 400）时，
///    自动无缝切换为官方标准 `{"path": "", "payload": "<YAML>"}` 内存热加载，并保持活跃控制通道名一致。
pub fn reload_mihomo_configs(
    endpoint: &ClashControlEndpoint,
    secrets: &[String],
    runtime_yaml_path: &Path,
) -> Result<(), String> {
    let fallback_yaml = fs::read_to_string(runtime_yaml_path).ok();
    reload_mihomo_configs_with_payload(
        endpoint,
        secrets,
        runtime_yaml_path,
        fallback_yaml.as_deref(),
    )
}

/// 在内存 YAML payload 副本中对齐当前活跃的控制通道（NamedPipe / UnixSocket），
/// 防止 Clash Verge Service 模式下磁盘配置中的 `sidecar-release` 管道名与运行中的 `production` 管道冲突
pub fn sanitize_yaml_payload_for_endpoint(
    raw_yaml: &str,
    endpoint: &ClashControlEndpoint,
) -> String {
    let nl = if raw_yaml.contains("\r\n") { "\r\n" } else { "\n" };
    let had_trailing_nl = raw_yaml.ends_with('\n');
    let mut lines: Vec<String> = raw_yaml
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    if had_trailing_nl && lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    match endpoint {
        ClashControlEndpoint::NamedPipe(active_pipe) => {
            for line in &mut lines {
                if !line.starts_with(' ')
                    && !line.starts_with('\t')
                    && line.starts_with("external-controller-pipe:")
                {
                    *line = format!("external-controller-pipe: {active_pipe}");
                }
            }
        }
        ClashControlEndpoint::UnixSocket(active_sock) => {
            let sock_str = active_sock.to_string_lossy();
            for line in &mut lines {
                if !line.starts_with(' ')
                    && !line.starts_with('\t')
                    && line.starts_with("external-controller-unix:")
                {
                    *line = format!("external-controller-unix: {sock_str}");
                }
            }
        }
        ClashControlEndpoint::Tcp(_) => {}
    }

    let mut joined = lines.join(nl);
    if had_trailing_nl && !joined.is_empty() {
        joined.push_str(nl);
    }
    joined
}

fn is_safe_paths_rejection(status_code: u16, body: &str) -> bool {
    if status_code != 400 {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("safe_paths")
        || lower.contains("not subpath")
        || lower.contains("home directory")
}

fn reload_mihomo_configs_with_payload(
    endpoint: &ClashControlEndpoint,
    secrets: &[String],
    runtime_yaml_path: &Path,
    yaml_content: Option<&str>,
) -> Result<(), String> {
    let path_body = serde_json::json!({
        "path": runtime_yaml_path.to_string_lossy().to_string()
    })
    .to_string();

    let candidates: Vec<String> = if secrets.is_empty() {
        vec![String::new()]
    } else {
        secrets.to_vec()
    };

    let mut last_err = String::from("控制通道未响应");
    for secret in candidates {
        match send_controller_http_request(
            endpoint,
            "PUT",
            "/configs?force=true",
            &secret,
            Some(&path_body),
            Duration::from_millis(5000),
        ) {
            Ok(resp) if resp.status_code == 200 || resp.status_code == 204 => {
                return Ok(());
            }
            Ok(resp) if resp.status_code == 401 || resp.status_code == 403 => {
                last_err = format!("Mihomo 控制面认证未通过 (HTTP {})", resp.status_code);
                continue;
            }
            Ok(resp) if is_safe_paths_rejection(resp.status_code, &resp.body) => {
                let raw_yaml_owned;
                let yaml_str = match yaml_content {
                    Some(s) => s,
                    None => {
                        raw_yaml_owned = fs::read_to_string(runtime_yaml_path).map_err(|e| {
                            format!(
                                "Mihomo 启用了 SAFE_PATHS 沙箱且读取配置内容失败: {e}"
                            )
                        })?;
                        &raw_yaml_owned
                    }
                };
                let sanitized = sanitize_yaml_payload_for_endpoint(yaml_str, endpoint);
                let payload_body = serde_json::json!({
                    "path": "",
                    "payload": sanitized
                })
                .to_string();
                let fallback_resp = send_controller_http_request(
                    endpoint,
                    "PUT",
                    "/configs?force=true",
                    &secret,
                    Some(&payload_body),
                    Duration::from_millis(8000),
                )?;
                if fallback_resp.status_code == 200 || fallback_resp.status_code == 204 {
                    return Ok(());
                }
                return Err(format!(
                    "Mihomo 内存 payload 热重载返回 HTTP {}: {}",
                    fallback_resp.status_code,
                    fallback_resp.body.trim()
                ));
            }
            Ok(resp) => {
                return Err(format!(
                    "Mihomo 热重载返回 HTTP {}: {}",
                    resp.status_code,
                    resp.body.trim()
                ));
            }
            Err(e) => {
                last_err = e;
                break;
            }
        }
    }
    Err(last_err)
}

fn send_controller_http_request(
    endpoint: &ClashControlEndpoint,
    method: &str,
    path: &str,
    secret: &str,
    json_body: Option<&str>,
    timeout: Duration,
) -> Result<RawHttpResponse, String> {
    let body_bytes = json_body.unwrap_or("").as_bytes().to_vec();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if !secret.is_empty() {
        // 过滤换行符防止 HTTP 头注入
        let clean_secret: String = secret
            .chars()
            .filter(|&c| c != '\r' && c != '\n')
            .collect();
        req.push_str(&format!("Authorization: Bearer {clean_secret}\r\n"));
    }
    if json_body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");
    let mut wire = req.into_bytes();
    wire.extend_from_slice(&body_bytes);

    let ep_clone = endpoint.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = execute_wire_io(&ep_clone, &wire, timeout);
        let _ = tx.send(res);
    });

    match rx.recv_timeout(timeout + Duration::from_millis(250)) {
        Ok(Ok(raw_bytes)) => parse_raw_http_response(&raw_bytes),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(format!("访问 {} 超时", endpoint.display_label())),
    }
}

fn execute_wire_io(
    endpoint: &ClashControlEndpoint,
    wire: &[u8],
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    match endpoint {
        ClashControlEndpoint::Tcp(addr_str) => {
            let sock_addr: SocketAddr = addr_str
                .parse()
                .map_err(|e| format!("无效控制器地址 {addr_str}: {e}"))?;
            let mut stream = TcpStream::connect_timeout(&sock_addr, timeout)
                .map_err(|e| format!("连接 {addr_str} 失败: {e}"))?;
            let _ = stream.set_read_timeout(Some(timeout));
            let _ = stream.set_write_timeout(Some(timeout));
            stream
                .write_all(wire)
                .map_err(|e| format!("发送请求失败: {e}"))?;
            let mut buf = Vec::with_capacity(1024);
            stream
                .read_to_end(&mut buf)
                .map_err(|e| format!("读取响应失败: {e}"))?;
            Ok(buf)
        }
        ClashControlEndpoint::NamedPipe(pipe_path) => {
            let mut last_err = None;
            let mut file_opt = None;
            for attempt in 0..3 {
                match fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(pipe_path)
                {
                    Ok(f) => {
                        file_opt = Some(f);
                        break;
                    }
                    Err(e) => {
                        last_err = Some(e);
                        if attempt < 2 {
                            std::thread::sleep(Duration::from_millis(30));
                        }
                    }
                }
            }
            let mut pipe = file_opt.ok_or_else(|| {
                format!(
                    "打开命名管道 {pipe_path} 失败: {}",
                    last_err
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "未知错误".to_string())
                )
            })?;
            pipe.write_all(wire)
                .map_err(|e| format!("写入命名管道失败: {e}"))?;
            let _ = pipe.flush();
            read_http_message_bounded(&mut pipe)
        }
        ClashControlEndpoint::UnixSocket(sock_path) => {
            #[cfg(unix)]
            {
                use std::os::unix::net::UnixStream;
                let mut stream = UnixStream::connect(sock_path)
                    .map_err(|e| format!("连接 Unix Socket {} 失败: {e}", sock_path.display()))?;
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                stream
                    .write_all(wire)
                    .map_err(|e| format!("写入 Unix Socket 失败: {e}"))?;
                read_http_message_bounded(&mut stream)
            }
            #[cfg(not(unix))]
            {
                let _ = sock_path;
                Err("当前平台不支持 Unix Domain Socket".to_string())
            }
        }
    }
}

/// 从管道或流中读取完整 HTTP/1.1 响应（兼容 `204 No Content`、`Content-Length` 与 `Connection: close`）
fn read_http_message_bounded(reader: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let mut header_end: Option<usize> = None;
    let mut expected_total: Option<usize> = None;

    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if header_end.is_none() {
                    if let Some(pos) = find_double_crlf(&buf) {
                        let h_end = pos + 4;
                        header_end = Some(h_end);
                        let head_str = String::from_utf8_lossy(&buf[..pos]);
                        let status = parse_status_line_code(&head_str).unwrap_or(0);
                        if status == 204 || status == 304 {
                            expected_total = Some(h_end);
                        } else if let Some(cl) = parse_content_length(&head_str) {
                            expected_total = Some(h_end + cl);
                        }
                    }
                }
                if let Some(total) = expected_total {
                    if buf.len() >= total {
                        break;
                    }
                }
                if buf.len() > 256 * 1024 {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                if !buf.is_empty() && header_end.is_some() {
                    break;
                }
                return Err(format!("读取控制通道响应失败: {e}"));
            }
        }
    }
    Ok(buf)
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_status_line_code(head: &str) -> Option<u16> {
    let first_line = head.lines().next()?;
    let mut parts = first_line.split_whitespace();
    let _http_ver = parts.next()?;
    parts.next()?.parse::<u16>().ok()
}

fn parse_content_length(head: &str) -> Option<usize> {
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                return v.trim().parse::<usize>().ok();
            }
        }
    }
    None
}

fn parse_raw_http_response(raw: &[u8]) -> Result<RawHttpResponse, String> {
    let Some(pos) = find_double_crlf(raw) else {
        return Err("控制面返回了非标准 HTTP 响应".to_string());
    };
    let head_str = String::from_utf8_lossy(&raw[..pos]);
    let status_code =
        parse_status_line_code(&head_str).ok_or_else(|| "无法解析 HTTP 状态码".to_string())?;
    let body_bytes = &raw[pos + 4..];
    let is_chunked = head_str.lines().any(|l| {
        l.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });
    let body = if is_chunked {
        decode_chunked_body(body_bytes)
    } else {
        String::from_utf8_lossy(body_bytes).to_string()
    };
    Ok(RawHttpResponse { status_code, body })
}

fn decode_chunked_body(raw: &[u8]) -> String {
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < raw.len() {
        let Some(rel_crlf) = raw[idx..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_str = String::from_utf8_lossy(&raw[idx..idx + rel_crlf]);
        let hex_part = size_str.split(';').next().unwrap_or("").trim();
        let Ok(chunk_size) = usize::from_str_radix(hex_part, 16) else {
            break;
        };
        idx += rel_crlf + 2;
        if chunk_size == 0 || idx + chunk_size > raw.len() {
            break;
        }
        out.extend_from_slice(&raw[idx..idx + chunk_size]);
        idx += chunk_size;
        if raw[idx..].starts_with(b"\r\n") {
            idx += 2;
        }
    }
    if out.is_empty() && !raw.starts_with(b"0\r\n") {
        String::from_utf8_lossy(raw).to_string()
    } else {
        String::from_utf8_lossy(&out).to_string()
    }
}

fn atomic_write_text(target: &Path, content: &str) -> std::io::Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("clash.cfg");
    let tmp_path = parent.join(format!(".{file_name}.aph-tmp-{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp_path)?;
        f.write_all(content.as_bytes())?;
        let _ = f.sync_all();
    }
    match fs::rename(&tmp_path, target) {
        Ok(()) => Ok(()),
        Err(_) => {
            let res = fs::write(target, content.as_bytes());
            let _ = fs::remove_file(&tmp_path);
            res
        }
    }
}
