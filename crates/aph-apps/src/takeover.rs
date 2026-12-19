//! 23 款 AI 应用无损代理接管、状态巡检、安全重启与受控启动服务。
//!
//! - 不改动系统全局代理，仅写入/恢复独立端口配置与隔离启动脚本
//! - 写操作前自动留存 `.backup.json` / `.ps1.bak`，100% 保留原有注释与无关键值
//! - Antigravity 启动器内置 150ms 端口探活守卫且严禁强杀正在运行的 Antigravity 会话
//! - 精确过滤 ChatGPT Desktop (MSIX) 伴生 `codex.exe`，避免误判 Codex CLI 在运行
//! - Windows 交互终端统一采用 UTF-16LE Base64 `-EncodedCommand` 防止 `wt.exe` 分号拆标签

use aph_core::{AppSeat, SeatTakeoverStatus};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::clash_bridge::{
    apply_clash_gemini_bridge, probe_clash_environment, restore_clash_gemini_bridge,
    ClashEnvironment, ClashProbeOverrides, GeminiRoutingMode,
};
use crate::jsonc::{
    is_empty_json_object, parse_jsonc, try_patch_object_in_place, try_restore_properties_in_place,
    BackupEntry,
};

const MANAGED_BLOCK_START: &str = "# >>> AgentProxyHub Managed Block >>>";
const MANAGED_BLOCK_END: &str = "# <<< AgentProxyHub Managed Block <<<";

#[derive(Debug, Clone, Copy)]
struct VsCodeIdeSpec {
    seat_id: &'static str,
    display_name: &'static str,
    roaming_folder_name: &'static str,
    win_exe_name: &'static str,
    win_install_subdir: &'static str,
    mac_app_name: &'static str,
    process_names: &'static [&'static str],
}

const VSCODE_IDE_SPECS: &[VsCodeIdeSpec] = &[
    VsCodeIdeSpec {
        seat_id: "cursor",
        display_name: "Cursor",
        roaming_folder_name: "Cursor",
        win_exe_name: "Cursor.exe",
        win_install_subdir: "cursor",
        mac_app_name: "Cursor",
        process_names: &["Cursor"],
    },
    VsCodeIdeSpec {
        seat_id: "windsurf",
        display_name: "Windsurf",
        roaming_folder_name: "Windsurf",
        win_exe_name: "Windsurf.exe",
        win_install_subdir: "Windsurf",
        mac_app_name: "Windsurf",
        process_names: &["Windsurf"],
    },
    VsCodeIdeSpec {
        seat_id: "kiro",
        display_name: "Kiro",
        roaming_folder_name: "Kiro",
        win_exe_name: "Kiro.exe",
        win_install_subdir: "Kiro",
        mac_app_name: "Kiro",
        process_names: &["Kiro"],
    },
    VsCodeIdeSpec {
        seat_id: "vscode-copilot",
        display_name: "VS Code Copilot",
        roaming_folder_name: "Code",
        win_exe_name: "Code.exe",
        win_install_subdir: "Microsoft VS Code",
        mac_app_name: "Visual Studio Code",
        process_names: &["Code"],
    },
    VsCodeIdeSpec {
        seat_id: "trae",
        display_name: "Trae",
        roaming_folder_name: "Trae",
        win_exe_name: "Trae.exe",
        win_install_subdir: "Trae",
        mac_app_name: "Trae",
        process_names: &["Trae"],
    },
    VsCodeIdeSpec {
        seat_id: "codebuddy",
        display_name: "CodeBuddy",
        roaming_folder_name: "CodeBuddy",
        win_exe_name: "CodeBuddy.exe",
        win_install_subdir: "CodeBuddy",
        mac_app_name: "CodeBuddy",
        process_names: &["CodeBuddy", "codebuddy"],
    },
];

fn find_vscode_spec(seat_id: &str) -> Option<&'static VsCodeIdeSpec> {
    VSCODE_IDE_SPECS
        .iter()
        .find(|s| s.seat_id.eq_ignore_ascii_case(seat_id))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsonTakeoverBackup {
    target_path: String,
    file_existed_before: bool,
    keys: HashMap<String, BackupEntry>,
}

static PROC_SNAPSHOT_CACHE: Lazy<Mutex<(Instant, HashSet<String>)>> = Lazy::new(|| {
    Mutex::new((
        Instant::now() - Duration::from_secs(60),
        HashSet::new(),
    ))
});

static PROC_SYS_POOL: Lazy<Mutex<System>> = Lazy::new(|| Mutex::new(System::new()));

static SAFE_ID_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[^a-zA-Z0-9_-]").unwrap());
static MANAGED_BLOCK_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(
        r"(?s){}.*?{}(\r?\n)?",
        regex::escape(MANAGED_BLOCK_START),
        regex::escape(MANAGED_BLOCK_END)
    ))
    .unwrap()
});
static ERROR_ACTION_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?m)^(\$ErrorActionPreference[^\r\n]*\r?\n)").unwrap());

type ProcessCheckerFn = Box<dyn Fn(&[&str]) -> bool + Send + Sync>;

struct InspectCache {
    expires_at: Instant,
    items: Vec<SeatTakeoverStatus>,
}

pub struct AppProxyTakeoverService {
    user_home: PathBuf,
    app_data_roaming: PathBuf,
    app_data_local: PathBuf,
    backup_dir: PathBuf,
    launchers_dir: PathBuf,
    is_macos: bool,
    has_custom_roaming: bool,
    clash_probe_overrides: Mutex<Option<ClashProbeOverrides>>,
    process_checker: ProcessCheckerFn,
    op_lock: Mutex<()>,
    inspect_cache: Mutex<Option<InspectCache>>,
}

impl AppProxyTakeoverService {
    pub fn new(
        custom_user_home: Option<&Path>,
        custom_app_data_roaming: Option<&Path>,
        custom_app_data_local: Option<&Path>,
        process_checker: Option<ProcessCheckerFn>,
        force_macos: Option<bool>,
    ) -> Self {
        let has_custom_home = custom_user_home
            .filter(|p| !p.as_os_str().is_empty())
            .is_some();
        let user_home = custom_user_home
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")));
        let is_macos = force_macos.unwrap_or(cfg!(target_os = "macos"));

        let app_data_roaming = custom_app_data_roaming
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| {
                if is_macos {
                    user_home.join("Library").join("Application Support")
                } else if has_custom_home {
                    user_home.join("AppData").join("Roaming")
                } else {
                    dirs::config_dir().unwrap_or_else(|| user_home.join("AppData").join("Roaming"))
                }
            });

        let app_data_local = custom_app_data_local
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| {
                if is_macos {
                    user_home.join("Library").join("Application Support")
                } else if has_custom_home {
                    user_home.join("AppData").join("Local")
                } else {
                    dirs::data_local_dir()
                        .unwrap_or_else(|| user_home.join("AppData").join("Local"))
                }
            });

        let has_custom_roaming = has_custom_home
            || custom_app_data_roaming
                .filter(|p| !p.as_os_str().is_empty())
                .is_some();
        let hub_dir = user_home.join(".agent-proxy-hub");
        Self {
            user_home,
            app_data_roaming,
            app_data_local,
            backup_dir: hub_dir.join("takeover-backups"),
            launchers_dir: hub_dir.join("launchers"),
            is_macos,
            has_custom_roaming,
            clash_probe_overrides: Mutex::new(None),
            process_checker: process_checker.unwrap_or_else(|| Box::new(default_check_process_running)),
            op_lock: Mutex::new(()),
            inspect_cache: Mutex::new(None),
        }
    }

    /// 供自动化测试注入隔离的 Clash 控制面/系统代理/TUN 探测状态，防止触碰宿主机真实环境
    pub fn set_clash_probe_overrides(&self, overrides: Option<ClashProbeOverrides>) {
        if let Ok(mut guard) = self.clash_probe_overrides.lock() {
            *guard = overrides;
        }
        self.invalidate_cache();
    }

    pub fn invalidate_cache(&self) {
        if let Ok(mut c) = self.inspect_cache.lock() {
            *c = None;
        }
        if let Ok(mut p) = PROC_SNAPSHOT_CACHE.lock() {
            p.0 = Instant::now() - Duration::from_secs(60);
        }
    }

    /// 只读检查全部席位的应用运行状态、接管状态与启动器路径（2.5s 短缓存）
    pub fn inspect_all(&self, seats: &[AppSeat]) -> Vec<SeatTakeoverStatus> {
        let _guard = self.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(cache) = self.inspect_cache.lock() {
            if let Some(ref c) = *cache {
                if Instant::now() <= c.expires_at && c.items.len() == seats.len() {
                    return c.items.clone();
                }
            }
        }
        let fresh: Vec<SeatTakeoverStatus> = seats
            .iter()
            .map(|s| self.inspect_seat_internal(s))
            .collect();
        if let Ok(mut cache) = self.inspect_cache.lock() {
            *cache = Some(InspectCache {
                expires_at: Instant::now() + Duration::from_millis(2500),
                items: fresh.clone(),
            });
        }
        fresh
    }

    pub fn inspect_seat(&self, seat: &AppSeat) -> SeatTakeoverStatus {
        let _guard = self.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.inspect_seat_internal(seat)
    }

    /// 对指定席位启用或无损还原代理接管配置
    pub fn set_takeover(&self, seat: &AppSeat, enable: bool) -> (bool, String, SeatTakeoverStatus) {
        let _guard = self.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        let res = match seat.id.to_lowercase().as_str() {
            "claude" => {
                if enable {
                    self.enable_claude_takeover(seat)
                } else {
                    self.restore_claude_takeover()
                }
            }
            "agy" | "antigravity" => {
                if enable {
                    self.enable_antigravity_takeover(seat)
                } else {
                    self.restore_antigravity_takeover()
                }
            }
            "chatgpt" => {
                if enable {
                    self.enable_chatgpt_launcher_takeover(seat)
                } else {
                    self.restore_chatgpt_launcher_takeover()
                }
            }
            "zed" => {
                if enable {
                    self.enable_zed_takeover(seat)
                } else {
                    self.restore_zed_takeover()
                }
            }
            "gemini-desktop" => {
                if enable {
                    self.enable_gemini_desktop_takeover(seat)
                } else {
                    self.restore_gemini_desktop_takeover(seat)
                }
            }
            other => {
                if let Some(spec) = find_vscode_spec(other) {
                    if enable {
                        self.enable_vscode_ide_takeover(seat, spec)
                    } else {
                        self.restore_vscode_ide_takeover(spec)
                    }
                } else if enable {
                    self.enable_generic_launcher_takeover(seat)
                } else {
                    self.restore_generic_launcher_takeover(seat)
                }
            }
        };

        if let Ok(mut c) = self.inspect_cache.lock() {
            *c = None;
        }
        let status = self.inspect_seat_internal(seat);
        match res {
            Ok(msg) => (true, msg, status),
            Err(err) => (false, format!("接管操作失败（原配置未改动）：{err}"), status),
        }
    }

    /// 若某席位已开启接管（含端口刚变更但受管配置/备份仍在的场景），自动刷新同步接管配置
    pub fn sync_if_taken_over(&self, seat: &AppSeat) {
        let status = self.inspect_seat(seat);
        if status.is_taken_over || self.has_active_managed_takeover(seat) {
            let _ = self.set_takeover(seat, true);
        }
    }

    fn has_active_managed_takeover(&self, seat: &AppSeat) -> bool {
        let lower = seat.id.to_lowercase();
        match lower.as_str() {
            "claude" => self.backup_dir.join("claude.backup.json").is_file(),
            "zed" => self.backup_dir.join("zed.backup.json").is_file(),
            "agy" | "antigravity" => {
                self.get_antigravity_proxy_launcher_path().is_file()
                    || self.backup_dir.join("agy-run-launch.ps1.bak").is_file()
            }
            "chatgpt" => self.get_codex_launcher_path().is_file(),
            "gemini-desktop" => {
                self.get_generic_launcher_path(&seat.id).is_file()
                    || self.probe_clash_env().bridged_port.is_some()
            }
            other => {
                if let Some(spec) = find_vscode_spec(other) {
                    self.backup_dir
                        .join(format!("{}.backup.json", spec.seat_id))
                        .is_file()
                } else {
                    self.get_generic_launcher_path(&seat.id).is_file()
                }
            }
        }
    }

    /// 安全重启并携带独立代理端口重连（严禁终止正在运行的 Antigravity 与本网关进程）
    pub async fn graceful_restart_with_proxy(&self, seat: &AppSeat) -> (bool, String) {
        let seat_lower = seat.id.to_lowercase();
        if seat_lower == "agy" || seat_lower == "antigravity" {
            return (
                false,
                "为保护当前正在运行的 Antigravity 会话，系统禁止一键强制结束或自动重启 Antigravity；请先确认已开启「一键接管」，再由您手动重开窗口。".to_string(),
            );
        }

        if seat_lower == "gemini-desktop" {
            let current_pid = std::process::id();
            let killed = close_gemini_desktop_processes(current_pid).await;
            self.invalidate_process_caches();
            let (ok, msg) = self.launch_with_proxy(seat, None, None, None, true, None);
            return if ok {
                if killed > 0 {
                    (
                        true,
                        format!("已关闭 {killed} 个旧 Gemini 窗口进程并重连 :{}：{msg}", seat.local_port),
                    )
                } else {
                    (true, msg)
                }
            } else {
                (false, msg)
            };
        }

        let proc_names = resolve_process_names(&seat_lower);
        let is_multi_window_ide = find_vscode_spec(&seat_lower).is_some() || seat_lower == "zed";
        let is_claude_desktop = seat_lower == "claude-desktop";
        let is_claude_cli = seat_lower == "claude";
        let is_gemini_cli = seat_lower == "gemini-cli";
        let current_pid = std::process::id();
        let mut killed = 0usize;

        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        for (pid, proc_info) in sys.processes() {
            if pid.as_u32() == current_pid {
                continue;
            }
            let pname = proc_info.name().to_string_lossy();
            let pname_stem = pname.strip_suffix(".exe").unwrap_or(&pname);
            if pname_stem.to_lowercase().contains("antigravity")
                || pname_stem.to_lowercase().contains("language_server")
                || pname_stem.to_lowercase().contains("agentproxyhub")
            {
                continue;
            }
            if !proc_names
                .iter()
                .any(|target| target.eq_ignore_ascii_case(pname_stem))
            {
                continue;
            }

            let exe_path = proc_info
                .exe()
                .map(|p| p.to_string_lossy().to_lowercase())
                .unwrap_or_default();

            // 双向防误杀：claude-desktop 不误杀 CLI，claude CLI 不误杀 Claude Desktop
            if is_claude_desktop
                && (exe_path.contains("npm")
                    || exe_path.contains("nodejs")
                    || exe_path.contains(".claude")
                    || exe_path.contains("bun")
                    || exe_path.contains("pnpm"))
            {
                continue;
            }
            if is_claude_cli
                && (exe_path.contains("anthropicclaude")
                    || exe_path.contains("windowsapps")
                    || exe_path.contains("claude.app"))
            {
                continue;
            }
            if seat_lower == "chatgpt" && is_bundled_desktop_codex_path(Some(&exe_path)) {
                continue;
            }
            // 防误杀：gemini-cli 不误杀 Gemini Desktop
            if is_gemini_cli
                && (exe_path.contains("google\\gemini")
                    || exe_path.contains("google/gemini")
                    || exe_path.contains("programs\\gemini")
                    || exe_path.contains("programs/gemini")
                    || exe_path.contains("gemini.app"))
            {
                continue;
            }

            if !is_multi_window_ide && proc_info.kill() {
                killed += 1;
            }
        }

        if killed > 0 {
            tokio::time::sleep(Duration::from_millis(350)).await;
        }

        let (ok, msg) = self.launch_with_proxy(seat, None, None, None, true, None);
        if ok {
            if killed > 0 {
                (
                    true,
                    format!("已关闭 {killed} 个旧进程并重连 :{}：{msg}", seat.local_port),
                )
            } else {
                (true, msg)
            }
        } else {
            (false, msg)
        }
    }

    /// 将当前运行中的目标桌面应用主窗口还原并置顶聚焦（不重启、不中断对话）
    pub fn focus_seat_window(&self, seat: &AppSeat) -> (bool, String) {
        let base_seat_id = seat.id.split(":inst:").next().unwrap_or(&seat.id);
        let base_lower = base_seat_id.to_lowercase();

        let target_names: &[&str] = if base_lower == "agy" || base_lower == "antigravity" {
            &["Antigravity"]
        } else if base_lower == "gemini-desktop" {
            &["Gemini"]
        } else {
            resolve_process_names(&base_lower)
        };

        if self.is_macos {
            let mac_gemini_app = if base_lower == "gemini-desktop" {
                let (native_pids, _) = collect_gemini_desktop_pids(std::process::id());
                if !native_pids.is_empty() || self.resolve_gemini_native_target(seat).is_some() {
                    "Gemini"
                } else {
                    match self.resolve_chromium_host(seat).map(|(_, l)| l) {
                        Some("Microsoft Edge") => "Microsoft Edge",
                        Some("Brave") => "Brave Browser",
                        _ => "Google Chrome",
                    }
                }
            } else {
                "Gemini"
            };
            let app_name = match base_lower.as_str() {
                "agy" | "antigravity" => "Antigravity",
                "claude-desktop" => "Claude",
                "chatgpt-desktop" => "ChatGPT",
                "gemini-desktop" => mac_gemini_app,
                "cursor" => "Cursor",
                "windsurf" => "Windsurf",
                "kiro" => "Kiro",
                "vscode-copilot" => "Visual Studio Code",
                "zed" => "Zed",
                "trae" => "Trae",
                "codebuddy" => "CodeBuddy",
                _ => {
                    return (
                        false,
                        format!("{} 为 CLI 终端工具，请直接点击「新开专线终端」", seat.name),
                    )
                }
            };
            return match Command::new("open").args(["-a", app_name]).spawn() {
                Ok(_) => (true, format!("已将 {} 窗口唤起至前台", seat.name)),
                Err(e) => (false, format!("唤起 {} 窗口失败: {e}", seat.name)),
            };
        }

        #[cfg(windows)]
        {
            if target_names.is_empty() {
                return (
                    false,
                    format!("{} 为 CLI 终端工具，请直接点击「新开专线终端」", seat.name),
                );
            }
            let pids = if base_lower == "gemini-desktop" {
                let (native_pids, container_pids) =
                    collect_gemini_desktop_pids(std::process::id());
                native_pids.into_iter().chain(container_pids).collect()
            } else {
                collect_matching_pids(target_names, &base_lower)
            };
            if pids.is_empty() {
                return (
                    false,
                    format!("未检测到运行中的 {} 进程，请先点击「专线启动」", seat.name),
                );
            }
            if focus_top_level_window_for_pids(&pids) {
                (true, format!("已将 {} 窗口还原并置顶聚焦", seat.name))
            } else {
                (
                    false,
                    format!(
                        "检测到 {} 在后台运行，但未找到可聚焦主窗口（可能已最小化至托盘）",
                        seat.name
                    ),
                )
            }
        }

        #[cfg(not(windows))]
        {
            let _ = target_names;
            (false, format!("当前平台暂不支持自动置顶 {} 窗口", seat.name))
        }
    }

    /// 仅供显式「一键切号并重启」调用：优雅关闭 Antigravity 主窗口并清理同目录伴生 daemon，严禁误杀本程序
    pub async fn close_antigravity_gracefully(&self) -> (bool, usize, String) {
        let my_pid = std::process::id();

        let (initial_pids, install_dirs) = collect_antigravity_pids_and_dirs(my_pid);
        if initial_pids.is_empty() {
            self.invalidate_process_caches();
            return (true, 0, "未检测到运行中的 Antigravity 进程".to_string());
        }

        // 第一阶段：发送优雅关闭信号（Windows WM_CLOSE / macOS AppleScript quit）
        #[cfg(windows)]
        {
            post_wm_close_for_pids(&initial_pids);
        }
        #[cfg(target_os = "macos")]
        {
            let _ = Command::new("osascript")
                .args(["-e", "tell application \"Antigravity\" to quit"])
                .output();
        }

        // 等待最多 4.5 秒让 Antigravity 自行优雅刷盘退出
        for _ in 0..18 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let (rem, _) = collect_antigravity_pids_and_dirs(my_pid);
            if rem.is_empty() {
                break;
            }
        }

        // 第二阶段：定向清理残留的 Antigravity.exe 及同安装目录下伴生 language_server* daemon（防止切号复活旧账号）
        let mut closed_count = initial_pids.len();
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
        );
        let mut leftover_killed = 0usize;
        for (pid, proc_info) in sys.processes() {
            let pid_u32 = pid.as_u32();
            if pid_u32 == my_pid {
                continue;
            }
            let raw_name = proc_info.name().to_string_lossy();
            let stem = raw_name.strip_suffix(".exe").unwrap_or(&raw_name);
            let stem_lower = stem.to_ascii_lowercase();
            if stem_lower.contains("agentproxyhub") || stem_lower.contains("agent_proxy_hub") {
                continue;
            }
            let exe_lower = proc_info
                .exe()
                .map(|p| p.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();

            let is_agy_main = stem_lower == "antigravity";
            let is_agy_companion = (stem_lower.starts_with("language_server")
                || stem_lower.contains("jetski")
                || stem_lower.starts_with("agy-desktop-helper")
                || stem_lower.starts_with("agy-desktop-rtc"))
                && install_dirs
                    .iter()
                    .any(|dir| !dir.is_empty() && exe_lower.starts_with(dir));

            if (is_agy_main || is_agy_companion) && proc_info.kill() {
                leftover_killed += 1;
            }
        }
        if leftover_killed > 0 {
            closed_count = closed_count.max(leftover_killed);
            // 确认残余主进程与 language_server 句柄已完全释放，防止退出落盘覆盖刚写入的 Unified 凭据
            for _ in 0..8 {
                tokio::time::sleep(Duration::from_millis(200)).await;
                let (rem, _) = collect_antigravity_pids_and_dirs(my_pid);
                if rem.is_empty() {
                    break;
                }
            }
        }

        self.invalidate_process_caches();
        (
            true,
            closed_count,
            format!("已优雅关闭 Antigravity（处理 {closed_count} 个相关进程）"),
        )
    }

    fn invalidate_process_caches(&self) {
        if let Ok(mut guard) = self.inspect_cache.lock() {
            *guard = None;
        }
        if let Ok(mut snap) = PROC_SNAPSHOT_CACHE.lock() {
            snap.0 = Instant::now() - Duration::from_secs(60);
        }
    }

    /// 以独立进程环境变量注入/独立 User-Data-Dir 方式受控启动目标 AI 应用
    pub fn launch_with_proxy(
        &self,
        seat: &AppSeat,
        profile_dir: Option<&str>,
        extra_args: Option<&str>,
        working_directory: Option<&str>,
        inject_webrtc_guard: bool,
        exit_timezone: Option<&str>,
    ) -> (bool, String) {
        self.launch_with_proxy_and_env(
            seat,
            profile_dir,
            extra_args,
            working_directory,
            inject_webrtc_guard,
            exit_timezone,
            None,
            None,
        )
    }

    /// 以独立进程环境变量注入 + 可选激活档案安全环境变量（一次性自毁脚本，绝不入命令行）受控启动目标 AI 应用
    #[allow(clippy::too_many_arguments)]
    pub fn launch_with_proxy_and_env(
        &self,
        seat: &AppSeat,
        profile_dir: Option<&str>,
        extra_args: Option<&str>,
        working_directory: Option<&str>,
        inject_webrtc_guard: bool,
        exit_timezone: Option<&str>,
        extra_env: Option<&std::collections::BTreeMap<String, String>>,
        profile_banner: Option<&str>,
    ) -> (bool, String) {
        let _guard = self.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        let base_seat_id = seat.id.split(":inst:").next().unwrap_or(&seat.id);
        let base_lower = base_seat_id.to_lowercase();
        let proxy_http = format!("http://127.0.0.1:{}", seat.local_port);
        let proxy_socks = format!("socks5h://127.0.0.1:{}", seat.local_port);
        let mut no_proxy = build_effective_no_proxy(seat, self.is_macos);
        // 若激活中转档案指向本机或局域网私网 IP，自动追加其精确 Host 进 NO_PROXY（兼容不支持 CIDR 的 Node.js CLI）
        if let Some(env_map) = extra_env {
            for (k, v) in env_map {
                if k.ends_with("_BASE_URL") {
                    if let Some(local_host) = crate::multi_accounts::is_local_or_private_api_base_url(v) {
                        if !no_proxy
                            .split(',')
                            .any(|item| item.trim().eq_ignore_ascii_case(&local_host))
                        {
                            if !no_proxy.is_empty() {
                                no_proxy.push(',');
                            }
                            no_proxy.push_str(&local_host);
                        }
                    }
                }
            }
        }
        let bypass_list = build_chromium_bypass_list(&no_proxy);

        let clean_profile = profile_dir.map(str::trim).filter(|s| !s.is_empty());

        if base_lower == "agy" || base_lower == "antigravity" {
            let status = self.inspect_seat_internal(seat);
            if clean_profile.is_none() && status.is_process_running {
                return (
                    true,
                    format!(
                        "检测到 Antigravity 正在运行，为保护当前会话未强制重启；请确认已开启「一键接管」，下次打开 Antigravity 即可通过 :{} 独立出口运行。",
                        seat.local_port
                    ),
                );
            }

            if self.is_macos {
                let target = resolve_custom_or_detected(seat, || Some("Antigravity".to_string()))
                    .unwrap_or_else(|| "Antigravity".to_string());
                let mut cmd = Command::new("open");
                cmd.args(["-n", "-a", &target, "--args"])
                    .arg(format!("--proxy-server={proxy_http}"))
                    .arg(format!("--proxy-bypass-list={bypass_list}"));
                if inject_webrtc_guard {
                    cmd.arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                }
                if let Some(pd) = clean_profile {
                    cmd.arg(format!("--user-data-dir={pd}"));
                }
                append_split_args(&mut cmd, extra_args);
                apply_proxy_env(&mut cmd, &proxy_http, &proxy_socks, &no_proxy, exit_timezone);
                return match cmd.spawn() {
                    Ok(_) => (true, format!("已携带 :{} 代理参数启动 Antigravity", seat.local_port)),
                    Err(e) => (false, format!("启动 Antigravity 失败: {e}")),
                };
            }

            let zh_script = self.get_antigravity_zh_launch_script_path();
            if clean_profile.is_none()
                && seat.custom_executable_path.as_deref().is_none_or(|s| s.trim().is_empty())
                && zh_script.is_file()
            {
                let ps_exe = resolve_windows_powershell_exe();
                let mut cmd = Command::new(ps_exe);
                cmd.args([
                    "-NoProfile",
                    "-WindowStyle",
                    "Hidden",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(&zh_script);
                apply_proxy_env(&mut cmd, &proxy_http, &proxy_socks, &no_proxy, exit_timezone);
                return match cmd.spawn() {
                    Ok(_) => (true, format!("已通过独立专线 (:{}) 拉起 Antigravity", seat.local_port)),
                    Err(e) => (false, format!("拉起 Antigravity 启动脚本失败: {e}")),
                };
            }

            if let Some(exe) = resolve_custom_or_detected(seat, || self.resolve_antigravity_exe()) {
                let mut cmd = Command::new(&exe);
                if let Some(wd) = working_directory.filter(|d| Path::new(d).is_dir()) {
                    cmd.current_dir(wd);
                }
                cmd.arg(format!("--proxy-server={proxy_http}"))
                    .arg(format!("--proxy-bypass-list={bypass_list}"));
                if inject_webrtc_guard {
                    cmd.arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                }
                if let Some(pd) = clean_profile {
                    cmd.arg(format!("--user-data-dir={pd}"));
                }
                append_split_args(&mut cmd, extra_args);
                apply_proxy_env(&mut cmd, &proxy_http, &proxy_socks, &no_proxy, exit_timezone);
                return match cmd.spawn() {
                    Ok(_) => (
                        true,
                        format!(
                            "已携带 :{} 代理参数启动 Antigravity{}",
                            seat.local_port,
                            if clean_profile.is_some() { " (独立配置目录)" } else { "" }
                        ),
                    ),
                    Err(e) => (false, format!("启动 Antigravity 失败: {e}")),
                };
            }

            return (
                false,
                "未找到本机 Antigravity 可执行文件，可使用专属启动脚本或在「应用接管 & CLI」指定自定义路径。".to_string(),
            );
        }

        if let Some(spec) = find_vscode_spec(&base_lower) {
            return self.launch_vscode_ide(
                seat,
                spec,
                &proxy_http,
                &proxy_socks,
                &no_proxy,
                &bypass_list,
                clean_profile,
                extra_args,
                working_directory,
                inject_webrtc_guard,
                exit_timezone,
            );
        }

        if base_lower == "zed" {
            let exe = if self.is_macos {
                Some("Zed".to_string())
            } else {
                resolve_custom_or_detected(seat, || self.resolve_zed_exe())
            };
            if let Some(target) = exe {
                let mut cmd = if self.is_macos {
                    let mut c = Command::new("open");
                    c.args(["-n", "-a", &target, "--args"]);
                    c
                } else {
                    Command::new(&target)
                };
                if let Some(pd) = clean_profile {
                    cmd.args(["--user-data-dir", pd]);
                }
                if let Some(wd) = working_directory.filter(|d| Path::new(d).is_dir()) {
                    cmd.current_dir(wd);
                }
                append_split_args(&mut cmd, extra_args);
                apply_proxy_env(&mut cmd, &proxy_http, &proxy_socks, &no_proxy, exit_timezone);
                return match cmd.spawn() {
                    Ok(_) => (true, format!("已携带 :{} 独立代理环境变量启动 Zed", seat.local_port)),
                    Err(e) => (false, format!("启动 Zed 失败: {e}")),
                };
            }
            return (false, "未找到 Zed 可执行文件，请先安装或指定自定义路径。".to_string());
        }

        if base_lower == "gemini-desktop" {
            return self.launch_gemini_desktop_dual_mode(
                seat,
                &proxy_http,
                &proxy_socks,
                &no_proxy,
                &bypass_list,
                clean_profile,
                extra_args,
                working_directory,
                inject_webrtc_guard,
                exit_timezone,
            );
        }

        if base_lower == "claude-desktop" || base_lower == "chatgpt-desktop" {
            let (label, mac_app) = match base_lower.as_str() {
                "chatgpt-desktop" => ("ChatGPT Desktop", "ChatGPT"),
                _ => ("Claude Desktop", "Claude"),
            };

            if self.is_macos {
                let target = resolve_custom_or_detected(seat, || Some(mac_app.to_string()))
                    .unwrap_or_else(|| mac_app.to_string());
                let mut cmd = Command::new("open");
                cmd.args(["-n", "-a", &target, "--args"])
                    .arg(format!("--proxy-server={proxy_http}"))
                    .arg(format!("--proxy-bypass-list={bypass_list}"));
                if inject_webrtc_guard {
                    cmd.arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                }
                if let Some(pd) = clean_profile {
                    cmd.arg(format!("--user-data-dir={pd}"));
                }
                append_split_args(&mut cmd, extra_args);
                apply_proxy_env(&mut cmd, &proxy_http, &proxy_socks, &no_proxy, exit_timezone);
                return match cmd.spawn() {
                    Ok(_) => (true, format!("已携带 :{} 独立代理参数启动 {label}", seat.local_port)),
                    Err(e) => (false, format!("启动 {label} 失败: {e}")),
                };
            }

            let detected = resolve_custom_or_detected(seat, || match base_lower.as_str() {
                "chatgpt-desktop" => self.resolve_chatgpt_desktop_exe(),
                _ => self.resolve_claude_desktop_exe(),
            });
            if let Some(exe) = detected {
                let mut cmd = Command::new(&exe);
                cmd.arg(format!("--proxy-server={proxy_http}"))
                    .arg(format!("--proxy-bypass-list={bypass_list}"));
                if inject_webrtc_guard {
                    cmd.arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                }
                if let Some(pd) = clean_profile {
                    cmd.arg(format!("--user-data-dir={pd}"));
                }
                append_split_args(&mut cmd, extra_args);
                apply_proxy_env(&mut cmd, &proxy_http, &proxy_socks, &no_proxy, exit_timezone);
                return match cmd.spawn() {
                    Ok(_) => (true, format!("已携带 :{} 独立代理参数启动 {label}", seat.local_port)),
                    Err(e) => (false, format!("启动 {label} 失败: {e}")),
                };
            }
            return (
                false,
                format!("未检测到本机 {label} 安装路径，可在「应用接管 & CLI」指定自定义可执行文件。"),
            );
        }

        // 其余全部 CLI 类席位：打开注入代理环境变量 + 可选激活档案密钥的交互终端
        let cli_hint = resolve_cli_hint(seat);
        if self.is_macos {
            match self.write_mac_launcher_script(
                seat,
                &seat.name,
                &cli_hint,
                clean_profile,
                extra_env,
                profile_banner,
            ) {
                Ok(script_path) => match Command::new("open").arg(&script_path).spawn() {
                    Ok(_) => (
                        true,
                        format!("已打开独立代理终端窗口（{} · :{}）", seat.name, seat.local_port),
                    ),
                    Err(e) => {
                        if extra_env.is_some_and(|m| !m.is_empty()) {
                            let _ = fs::remove_file(&script_path);
                        }
                        (false, format!("打开 macOS 终端失败: {e}"))
                    }
                },
                Err(e) => (false, format!("生成 macOS 启动脚本失败: {e}")),
            }
        } else {
            let mut init_parts = vec![
                format!("$env:HTTP_PROXY='{}'", escape_pwsh_single(&proxy_http)),
                format!("$env:HTTPS_PROXY='{}'", escape_pwsh_single(&proxy_http)),
                format!("$env:ALL_PROXY='{}'", escape_pwsh_single(&proxy_socks)),
                format!("$env:NO_PROXY='{}'", escape_pwsh_single(&no_proxy)),
            ];
            if let Some(tz) = exit_timezone.filter(|s| !s.trim().is_empty()) {
                init_parts.push(format!("$env:TZ='{}'", escape_pwsh_single(tz)));
            }
            if let Some(pd) = clean_profile {
                let esc_pd = escape_pwsh_single(pd);
                init_parts.push(format!("$env:CLAUDE_CONFIG_DIR='{esc_pd}'"));
                init_parts.push(format!("$env:CODEX_HOME='{esc_pd}'"));
                init_parts.push(format!("$env:GEMINI_CLI_HOME='{esc_pd}'"));
                init_parts.push(format!("$env:XDG_CONFIG_HOME='{esc_pd}'"));
            }
            if let Some(wd) = working_directory.filter(|d| Path::new(d).is_dir()) {
                init_parts.push(format!("Set-Location '{}'", escape_pwsh_single(wd)));
            }
            // 通过一次性自毁脚本 dot-source 注入激活档案 API Key（存放在用户私有目录，绝不暴露于命令行参数）
            let mut spawned_env_script: Option<PathBuf> = None;
            if let Some(env_map) = extra_env.filter(|m| !m.is_empty()) {
                let private_env_dir = self.launchers_dir.join("runtime-env");
                match crate::phase4_accounts::write_ephemeral_pwsh_env_script(
                    &private_env_dir,
                    env_map,
                    profile_banner,
                ) {
                    Ok(env_script) => {
                        init_parts.push(format!(
                            ". '{}'",
                            escape_pwsh_single(&env_script.to_string_lossy())
                        ));
                        spawned_env_script = Some(env_script);
                    }
                    Err(e) => {
                        return (false, format!("准备安全环境变量脚本失败: {e}"));
                    }
                }
            }
            init_parts.push(format!(
                "Write-Host '[Agent Proxy Hub] {} 独立专线已挂载 -> {}' -ForegroundColor Cyan",
                escape_pwsh_single(&seat.name),
                escape_pwsh_single(&proxy_http)
            ));
            init_parts.push(format!(
                "Write-Host '直接运行: {}' -ForegroundColor Green",
                escape_pwsh_single(&cli_hint)
            ));
            let init_cmd = init_parts.join("; ");
            match start_windows_interactive_shell(&init_cmd) {
                Ok(()) => (
                    true,
                    format!(
                        "已拉起 {} 独立专线终端（:{}）{}",
                        seat.name,
                        seat.local_port,
                        if extra_env.is_some_and(|m| !m.is_empty()) {
                            "并安全注入激活 API Key 档案"
                        } else {
                            ""
                        }
                    ),
                ),
                Err(e) => {
                    if let Some(ref p) = spawned_env_script {
                        let _ = fs::remove_file(p);
                    }
                    (false, format!("启动独立终端失败: {e}"))
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_vscode_ide(
        &self,
        seat: &AppSeat,
        spec: &VsCodeIdeSpec,
        proxy_http: &str,
        proxy_socks: &str,
        no_proxy: &str,
        bypass_list: &str,
        profile_dir: Option<&str>,
        extra_args: Option<&str>,
        working_directory: Option<&str>,
        inject_webrtc_guard: bool,
        exit_timezone: Option<&str>,
    ) -> (bool, String) {
        if self.is_macos {
            let target = resolve_custom_or_detected(seat, || Some(spec.mac_app_name.to_string()))
                .unwrap_or_else(|| spec.mac_app_name.to_string());
            let mut cmd = Command::new("open");
            if profile_dir.is_some() {
                cmd.arg("-n");
            }
            cmd.args(["-a", &target, "--args"])
                .arg(format!("--proxy-server={proxy_http}"))
                .arg(format!("--proxy-bypass-list={bypass_list}"));
            if inject_webrtc_guard {
                cmd.arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
            }
            if let Some(pd) = profile_dir {
                cmd.arg(format!("--user-data-dir={pd}"));
            }
            append_split_args(&mut cmd, extra_args);
            apply_proxy_env(&mut cmd, proxy_http, proxy_socks, no_proxy, exit_timezone);
            return match cmd.spawn() {
                Ok(_) => (
                    true,
                    format!("已携带 :{} 代理参数启动 {}", seat.local_port, spec.display_name),
                ),
                Err(e) => (false, format!("启动 {} 失败: {e}", spec.display_name)),
            };
        }

        if let Some(exe) = resolve_custom_or_detected(seat, || self.resolve_vscode_ide_exe(spec)) {
            let mut cmd = Command::new(&exe);
            if let Some(wd) = working_directory.filter(|d| Path::new(d).is_dir()) {
                cmd.current_dir(wd);
            }
            cmd.arg(format!("--proxy-server={proxy_http}"))
                .arg(format!("--proxy-bypass-list={bypass_list}"));
            if inject_webrtc_guard {
                cmd.arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
            }
            if let Some(pd) = profile_dir {
                cmd.arg(format!("--user-data-dir={pd}"));
            }
            append_split_args(&mut cmd, extra_args);
            apply_proxy_env(&mut cmd, proxy_http, proxy_socks, no_proxy, exit_timezone);
            return match cmd.spawn() {
                Ok(_) => (
                    true,
                    format!(
                        "已携带 :{} 代理参数启动 {}{}",
                        seat.local_port,
                        spec.display_name,
                        if profile_dir.is_some() { " (独立配置目录)" } else { "" }
                    ),
                ),
                Err(e) => (false, format!("启动 {} 失败: {e}", spec.display_name)),
            };
        }

        (
            false,
            format!(
                "未在常见路径找到 {}；可在「应用接管 & CLI」指定自定义可执行路径，或使用 settings.json 热接管。",
                spec.win_exe_name
            ),
        )
    }

    fn inspect_seat_internal(&self, seat: &AppSeat) -> SeatTakeoverStatus {
        let expected_proxy = format!("http://127.0.0.1:{}", seat.local_port);
        match seat.id.to_lowercase().as_str() {
            "claude" => self.inspect_claude(seat, &expected_proxy),
            "agy" | "antigravity" => self.inspect_antigravity(seat, &expected_proxy),
            "chatgpt" => self.inspect_chatgpt(seat, &expected_proxy),
            "zed" => self.inspect_zed(seat, &expected_proxy),
            "gemini-desktop" => self.inspect_gemini_desktop(seat, &expected_proxy),
            other => {
                if let Some(spec) = find_vscode_spec(other) {
                    self.inspect_vscode_ide(seat, &expected_proxy, spec)
                } else {
                    self.inspect_generic_launcher(seat, &expected_proxy)
                }
            }
        }
    }

    fn inspect_claude(&self, seat: &AppSeat, expected_proxy: &str) -> SeatTakeoverStatus {
        let path = self.get_claude_settings_path();
        let running = (self.process_checker)(&["claude"]);
        let taken_over = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| parse_jsonc(&raw))
            .and_then(|v| {
                v.get("env")
                    .and_then(|e| e.get("HTTPS_PROXY"))
                    .and_then(|p| p.as_str())
                    .map(|s| s.eq_ignore_ascii_case(expected_proxy))
            })
            .unwrap_or(false);

        SeatTakeoverStatus {
            seat_id: seat.id.clone(),
            is_process_running: running,
            supports_config_takeover: true,
            is_taken_over: taken_over,
            mode_summary: "Claude Code 配置直写 (~/.claude/settings.json)".to_string(),
            target_path: Some(path.to_string_lossy().to_string()),
            launch_executable: Some("claude".to_string()),
            status_hint: if taken_over {
                format!("已将 HTTPS_PROXY / HTTP_PROXY 写入 Claude Code 配置 ({expected_proxy})，保留全部已有凭据。")
            } else if running {
                format!("检测到 claude 正在运行但未接入 :{}，点击「一键接管」写入配置后新建对话/重启 CLI 生效。", seat.local_port)
            } else {
                format!("未接管配置：点击「一键接管」可将 {expected_proxy} 无损写入 ~/.claude/settings.json。")
            },
        }
    }

    fn inspect_vscode_ide(
        &self,
        seat: &AppSeat,
        expected_proxy: &str,
        spec: &VsCodeIdeSpec,
    ) -> SeatTakeoverStatus {
        let path = self.get_vscode_ide_settings_path(spec);
        let running = (self.process_checker)(spec.process_names);
        let taken_over = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| parse_jsonc(&raw))
            .and_then(|v| {
                v.get("http.proxy")
                    .and_then(|p| p.as_str())
                    .map(|s| s.eq_ignore_ascii_case(expected_proxy))
            })
            .unwrap_or(false);

        let exe = if self.is_macos {
            Some(format!("/Applications/{}.app", spec.mac_app_name))
        } else {
            self.resolve_vscode_ide_exe(spec)
        };

        SeatTakeoverStatus {
            seat_id: seat.id.clone(),
            is_process_running: running,
            supports_config_takeover: true,
            is_taken_over: taken_over,
            mode_summary: format!("{} User/settings.json 热接管", spec.display_name),
            target_path: Some(path.to_string_lossy().to_string()),
            launch_executable: exe,
            status_hint: if taken_over {
                format!("已接入 {} 配置 (http.proxy = {expected_proxy})，修改配置即刻热生效。", spec.display_name)
            } else if running {
                format!("检测到 {} 正在运行但未指向 :{}，点击「一键接管」立即写入 http.proxy 热生效。", spec.display_name, seat.local_port)
            } else {
                format!("未接管配置：点击「一键接管」即可把 {} 流量定向到 :{}。", spec.display_name, seat.local_port)
            },
        }
    }

    fn inspect_zed(&self, seat: &AppSeat, expected_proxy: &str) -> SeatTakeoverStatus {
        let path = self.get_zed_settings_path();
        let running = (self.process_checker)(&["Zed", "zed"]);
        let taken_over = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| parse_jsonc(&raw))
            .and_then(|v| {
                v.get("proxy")
                    .and_then(|p| p.as_str())
                    .map(|s| s.eq_ignore_ascii_case(expected_proxy))
            })
            .unwrap_or(false);

        let exe = if self.is_macos {
            Some("/Applications/Zed.app".to_string())
        } else {
            self.resolve_zed_exe()
        };

        SeatTakeoverStatus {
            seat_id: seat.id.clone(),
            is_process_running: running,
            supports_config_takeover: true,
            is_taken_over: taken_over,
            mode_summary: "Zed settings.json 原生代理字段热接管".to_string(),
            target_path: Some(path.to_string_lossy().to_string()),
            launch_executable: exe,
            status_hint: if taken_over {
                format!("已将 proxy = {expected_proxy} 无损写入 Zed settings.json。")
            } else {
                format!("未接管：点击「一键接管」把 Zed 独立配置定向到 :{}。", seat.local_port)
            },
        }
    }

    fn inspect_antigravity(&self, seat: &AppSeat, expected_proxy: &str) -> SeatTakeoverStatus {
        let zh_script = self.get_antigravity_zh_launch_script_path();
        let has_zh = !self.is_macos && zh_script.is_file();
        let agy_settings = self.get_antigravity_ide_settings_path();
        let launcher_cmd = self.get_antigravity_proxy_launcher_path();
        let running = (self.process_checker)(&["Antigravity", "language_server"]);

        let zh_matched = has_zh
            && fs::read_to_string(&zh_script)
                .map(|c| {
                    c.contains(MANAGED_BLOCK_START)
                        && c.to_lowercase().contains(&expected_proxy.to_lowercase())
                })
                .unwrap_or(false);

        let cmd_matched = fs::read_to_string(&launcher_cmd)
            .map(|c| c.to_lowercase().contains(&expected_proxy.to_lowercase()))
            .unwrap_or(false);

        let taken_over = if has_zh { zh_matched } else { cmd_matched };
        let exe = if self.is_macos {
            Some("/Applications/Antigravity.app".to_string())
        } else {
            self.resolve_antigravity_exe()
        };

        let hint = if taken_over && running {
            format!("启动器已接管 ({expected_proxy})；当前运行中的 Antigravity 若是在接管前启动的，重启一次应用后流量即切入 :{}。", seat.local_port)
        } else if taken_over {
            format!("启动器已接管（含 150ms 端口探活守卫）：直接从桌面快捷方式打开 Antigravity 即走 :{}。", seat.local_port)
        } else if running {
            format!("当前运行中的 Antigravity 启动时未传入 :{}（因此吞吐显示 0 B）；点击「一键接管」后下次打开即自动接入。", seat.local_port)
        } else {
            format!("未接管：点击「一键接管」将注入带端口探活守卫的启动配置并生成专属快捷脚本 ({expected_proxy})。")
        };

        SeatTakeoverStatus {
            seat_id: seat.id.clone(),
            is_process_running: running,
            supports_config_takeover: true,
            is_taken_over: taken_over,
            mode_summary: if has_zh {
                "Antigravity 自愈启动器守护接管 (带探活守卫)".to_string()
            } else {
                "Antigravity 专属代理启动器 + CLI 环境".to_string()
            },
            target_path: Some(
                if has_zh {
                    zh_script
                } else if agy_settings.is_file() {
                    agy_settings
                } else {
                    launcher_cmd.clone()
                }
                .to_string_lossy()
                .to_string(),
            ),
            launch_executable: exe.or_else(|| Some(launcher_cmd.to_string_lossy().to_string())),
            status_hint: hint,
        }
    }

    fn inspect_chatgpt(&self, seat: &AppSeat, expected_proxy: &str) -> SeatTakeoverStatus {
        let launcher_path = self.get_codex_launcher_path();
        let running = (self.process_checker)(&["codex"]);
        let taken_over = fs::read_to_string(&launcher_path)
            .map(|c| c.to_lowercase().contains(&expected_proxy.to_lowercase()))
            .unwrap_or(false);

        SeatTakeoverStatus {
            seat_id: seat.id.clone(),
            is_process_running: running,
            supports_config_takeover: true,
            is_taken_over: taken_over,
            mode_summary: "Codex / ChatGPT 独立专线启动器".to_string(),
            target_path: Some(launcher_path.to_string_lossy().to_string()),
            launch_executable: Some(launcher_path.to_string_lossy().to_string()),
            status_hint: if taken_over {
                format!("已生成 Codex 独立代理启动脚本 ({expected_proxy})，也可直接点击「专线启动」打开终端。")
            } else {
                "未生成启动封装：点击「一键接管」生成专属启动脚本，或点击「专线启动」拉起已注入环境的终端。".to_string()
            },
        }
    }

    fn inspect_generic_launcher(&self, seat: &AppSeat, expected_proxy: &str) -> SeatTakeoverStatus {
        let path = self.get_generic_launcher_path(&seat.id);
        let proc_names = resolve_running_check_tokens(&seat.id.to_lowercase());
        let running = (self.process_checker)(proc_names);
        let taken_over = fs::read_to_string(&path)
            .map(|c| c.to_lowercase().contains(&expected_proxy.to_lowercase()))
            .unwrap_or(false);

        SeatTakeoverStatus {
            seat_id: seat.id.clone(),
            is_process_running: running,
            supports_config_takeover: true,
            is_taken_over: taken_over,
            mode_summary: format!("{} 独立隔离启动脚本", seat.name),
            target_path: Some(path.to_string_lossy().to_string()),
            launch_executable: Some(path.to_string_lossy().to_string()),
            status_hint: if taken_over {
                format!("已生成 {} 专属代理启动脚本 ({expected_proxy})。", seat.name)
            } else {
                format!("未接管：点击「一键接管」生成独立隔离启动脚本，或直接点击「专线启动」。")
            },
        }
    }

    fn enable_claude_takeover(&self, seat: &AppSeat) -> Result<String, String> {
        let path = self.get_claude_settings_path();
        let proxy = format!("http://127.0.0.1:{}", seat.local_port);
        let updates = vec![
            ("HTTP_PROXY".to_string(), json!(proxy)),
            ("HTTPS_PROXY".to_string(), json!(proxy)),
            (
                "NO_PROXY".to_string(),
                json!(build_effective_no_proxy(seat, self.is_macos)),
            ),
        ];
        self.update_json_object_with_backup("claude", &path, &["env"], &updates)?;
        Ok(format!("已无损接管 Claude Code 配置（HTTPS_PROXY -> {proxy}）"))
    }

    fn restore_claude_takeover(&self) -> Result<String, String> {
        if self.restore_json_object_from_backup("claude", &["env"])? {
            Ok("已按备份无损还原 ~/.claude/settings.json 原始代理设置".to_string())
        } else {
            Ok("未检测到历史接管备份，~/.claude/settings.json 保持原样".to_string())
        }
    }

    fn enable_vscode_ide_takeover(
        &self,
        seat: &AppSeat,
        spec: &VsCodeIdeSpec,
    ) -> Result<String, String> {
        let path = self.get_vscode_ide_settings_path(spec);
        let proxy = format!("http://127.0.0.1:{}", seat.local_port);
        let updates = vec![
            ("http.proxy".to_string(), json!(proxy)),
            ("http.proxySupport".to_string(), json!("override")),
        ];
        self.update_json_object_with_backup(spec.seat_id, &path, &[], &updates)?;
        Ok(format!(
            "已无损写入 {} settings.json（http.proxy -> {proxy}）",
            spec.display_name
        ))
    }

    fn restore_vscode_ide_takeover(&self, spec: &VsCodeIdeSpec) -> Result<String, String> {
        if self.restore_json_object_from_backup(spec.seat_id, &[])? {
            Ok(format!("已按备份无损还原 {} 原始代理设置", spec.display_name))
        } else {
            Ok(format!("未检测到 {} 历史接管备份，原配置未改动", spec.display_name))
        }
    }

    fn enable_zed_takeover(&self, seat: &AppSeat) -> Result<String, String> {
        let path = self.get_zed_settings_path();
        let proxy = format!("http://127.0.0.1:{}", seat.local_port);
        self.update_json_object_with_backup(
            "zed",
            &path,
            &[],
            &[("proxy".to_string(), json!(proxy))],
        )?;
        Ok(format!("已无损写入 Zed settings.json（proxy -> {proxy}）"))
    }

    fn restore_zed_takeover(&self) -> Result<String, String> {
        if self.restore_json_object_from_backup("zed", &[])? {
            Ok("已按备份无损还原 Zed 原始代理设置".to_string())
        } else {
            Ok("未检测到 Zed 历史接管备份，原配置未改动".to_string())
        }
    }

    fn enable_antigravity_takeover(&self, seat: &AppSeat) -> Result<String, String> {
        let proxy = format!("http://127.0.0.1:{}", seat.local_port);
        let socks = format!("socks5h://127.0.0.1:{}", seat.local_port);
        let no_proxy = build_effective_no_proxy(seat, self.is_macos);

        fs::create_dir_all(&self.launchers_dir).map_err(|e| e.to_string())?;
        let launcher_path = self.get_antigravity_proxy_launcher_path();
        if self.is_macos {
            let esc_no_proxy = escape_bash_double(&no_proxy);
            let script = format!(
                "#!/bin/bash\nexport HTTP_PROXY=\"{proxy}\"\nexport HTTPS_PROXY=\"{proxy}\"\nexport ALL_PROXY=\"{socks}\"\nexport NO_PROXY=\"{esc_no_proxy}\"\nopen -a Antigravity --args --proxy-server=\"{proxy}\" --proxy-bypass-list=\"<-loopback>;localhost;127.0.0.1;[::1]\"\n"
            );
            fs::write(&launcher_path, script).map_err(|e| e.to_string())?;
            ensure_unix_executable(&launcher_path);
        } else {
            let exe = self
                .resolve_antigravity_exe()
                .unwrap_or_else(|| r"%LOCALAPPDATA%\Programs\antigravity\Antigravity.exe".to_string());
            let script = format!(
                "@echo off\r\nset \"HTTP_PROXY={proxy}\"\r\nset \"HTTPS_PROXY={proxy}\"\r\nset \"ALL_PROXY={socks}\"\r\nset \"NO_PROXY={no_proxy}\"\r\nstart \"\" \"{exe}\" --proxy-server=\"{proxy}\" --proxy-bypass-list=\"<-loopback>;localhost;127.0.0.1;[::1]\"\r\n"
            );
            fs::write(&launcher_path, script).map_err(|e| e.to_string())?;
        }

        let zh_script = self.get_antigravity_zh_launch_script_path();
        let mut injected_zh = false;
        if !self.is_macos && zh_script.is_file() {
            fs::create_dir_all(&self.backup_dir).map_err(|e| e.to_string())?;
            let bak_path = self.backup_dir.join("agy-run-launch.ps1.bak");
            let raw = fs::read_to_string(&zh_script).map_err(|e| e.to_string())?;
            if !bak_path.exists() {
                fs::write(&bak_path, strip_managed_block(&raw)).map_err(|e| e.to_string())?;
            }
            let block = build_powershell_probe_block(seat.local_port, &proxy, &socks, &no_proxy);
            let updated = upsert_managed_block_in_powershell(&raw, &block);
            write_utf8_bom(&zh_script, &updated).map_err(|e| e.to_string())?;
            injected_zh = true;
        }

        let ide_settings = self.get_antigravity_ide_settings_path();
        if ide_settings.is_file() {
            self.update_json_object_with_backup(
                "agy-ide",
                &ide_settings,
                &[],
                &[
                    ("http.proxy".to_string(), json!(proxy)),
                    ("http.proxySupport".to_string(), json!("override")),
                ],
            )?;
        }

        if injected_zh {
            Ok(format!(
                "已接管 Antigravity 启动器（:{}，含未启动网关自动直连守卫）；下次打开 Antigravity 即生效。",
                seat.local_port
            ))
        } else {
            Ok(format!(
                "已生成 Antigravity 专属代理启动器 ({})，后续通过该启动器或本控制台启动即走 :{}。",
                launcher_path.display(),
                seat.local_port
            ))
        }
    }

    fn restore_antigravity_takeover(&self) -> Result<String, String> {
        let zh_script = self.get_antigravity_zh_launch_script_path();
        if !self.is_macos && zh_script.is_file() {
            let raw = fs::read_to_string(&zh_script).map_err(|e| e.to_string())?;
            if raw.contains(MANAGED_BLOCK_START) {
                let cleaned = strip_managed_block(&raw);
                write_utf8_bom(&zh_script, &cleaned).map_err(|e| e.to_string())?;
            }
            let bak_path = self.backup_dir.join("agy-run-launch.ps1.bak");
            let _ = fs::remove_file(bak_path);
        }

        let launcher_path = self.get_antigravity_proxy_launcher_path();
        let _ = fs::remove_file(launcher_path);
        let _ = self.restore_json_object_from_backup("agy-ide", &[]);
        Ok("已安全移除 Antigravity 托管代理块并还原原始启动配置".to_string())
    }

    fn enable_chatgpt_launcher_takeover(&self, seat: &AppSeat) -> Result<String, String> {
        fs::create_dir_all(&self.launchers_dir).map_err(|e| e.to_string())?;
        let proxy = format!("http://127.0.0.1:{}", seat.local_port);
        let socks = format!("socks5h://127.0.0.1:{}", seat.local_port);
        let no_proxy = build_effective_no_proxy(seat, self.is_macos);
        let path = self.get_codex_launcher_path();

        if self.is_macos {
            let esc_no_proxy = escape_bash_double(&no_proxy);
            let content = format!(
                "#!/bin/bash\nexport HTTP_PROXY=\"{proxy}\"\nexport HTTPS_PROXY=\"{proxy}\"\nexport ALL_PROXY=\"{socks}\"\nexport NO_PROXY=\"{esc_no_proxy}\"\necho \"[Agent Proxy Hub] Codex 独立专线已挂载 -> $HTTPS_PROXY\"\nexec $SHELL -l\n"
            );
            fs::write(&path, content).map_err(|e| e.to_string())?;
            ensure_unix_executable(&path);
        } else {
            let block = build_powershell_probe_block(seat.local_port, &proxy, &socks, &no_proxy);
            let content = format!(
                "# Agent Proxy Hub — Codex CLI / ChatGPT 独立代理终端启动脚本\r\n{block}\r\nWrite-Host '[Agent Proxy Hub] Codex CLI 独立出口已准备 -> {proxy}' -ForegroundColor Cyan\r\n"
            );
            write_utf8_bom(&path, &content).map_err(|e| e.to_string())?;
        }
        Ok(format!(
            "已生成 Codex / ChatGPT 专属专线启动脚本（:{}）",
            seat.local_port
        ))
    }

    fn restore_chatgpt_launcher_takeover(&self) -> Result<String, String> {
        let _ = fs::remove_file(self.get_codex_launcher_path());
        Ok("已移除 Codex / ChatGPT 托管启动脚本".to_string())
    }

    fn enable_generic_launcher_takeover(&self, seat: &AppSeat) -> Result<String, String> {
        fs::create_dir_all(&self.launchers_dir).map_err(|e| e.to_string())?;
        let path = self.get_generic_launcher_path(&seat.id);
        let http = format!("http://127.0.0.1:{}", seat.local_port);
        let socks = format!("socks5h://127.0.0.1:{}", seat.local_port);
        let no_proxy = build_effective_no_proxy(seat, self.is_macos);
        let bypass = build_chromium_bypass_list(&no_proxy);
        let cli = resolve_cli_hint(seat);

        if self.is_macos {
            let body = match seat.id.to_lowercase().as_str() {
                "claude-desktop" => format!(
                    "#!/usr/bin/env bash\nexport HTTPS_PROXY=\"{}\"\nexport HTTP_PROXY=\"{}\"\nexport ALL_PROXY=\"{}\"\nexport NO_PROXY=\"{}\"\nopen -a Claude --args --proxy-server=\"{}\" --proxy-bypass-list=\"{}\" --force-webrtc-ip-handling-policy=disable_non_proxied_udp\n",
                    escape_bash_double(&http),
                    escape_bash_double(&http),
                    escape_bash_double(&socks),
                    escape_bash_double(&no_proxy),
                    escape_bash_double(&http),
                    escape_bash_double(&bypass)
                ),
                "chatgpt-desktop" => format!(
                    "#!/usr/bin/env bash\nexport HTTPS_PROXY=\"{}\"\nexport HTTP_PROXY=\"{}\"\nexport ALL_PROXY=\"{}\"\nexport NO_PROXY=\"{}\"\nopen -a ChatGPT --args --proxy-server=\"{}\" --proxy-bypass-list=\"{}\" --force-webrtc-ip-handling-policy=disable_non_proxied_udp\n",
                    escape_bash_double(&http),
                    escape_bash_double(&http),
                    escape_bash_double(&socks),
                    escape_bash_double(&no_proxy),
                    escape_bash_double(&http),
                    escape_bash_double(&bypass)
                ),
                "gemini-desktop" => format!(
                    "#!/usr/bin/env bash\n# Google Gemini Desktop 官方禁止 --proxy-server 命令行参数，改用环境变量 + WebRTC 防护启动\nexport HTTPS_PROXY=\"{}\"\nexport HTTP_PROXY=\"{}\"\nexport ALL_PROXY=\"{}\"\nexport NO_PROXY=\"{}\"\nopen -a Gemini --args --force-webrtc-ip-handling-policy=disable_non_proxied_udp\n",
                    escape_bash_double(&http),
                    escape_bash_double(&http),
                    escape_bash_double(&socks),
                    escape_bash_double(&no_proxy)
                ),
                _ => format!(
                    "#!/usr/bin/env bash\nexport HTTPS_PROXY=\"{}\"\nexport HTTP_PROXY=\"{}\"\nexport ALL_PROXY=\"{}\"\nexport NO_PROXY=\"{}\"\necho \"[Agent Proxy Hub] {} 独立出口已就绪 ({})\"\nexec \"{}\" \"$@\"\n",
                    escape_bash_double(&http),
                    escape_bash_double(&http),
                    escape_bash_double(&socks),
                    escape_bash_double(&no_proxy),
                    escape_bash_double(&seat.name),
                    escape_bash_double(&http),
                    escape_bash_double(&cli)
                ),
            };
            fs::write(&path, body).map_err(|e| e.to_string())?;
            ensure_unix_executable(&path);
        } else {
            let resolved_gpt = resolve_custom_or_detected(seat, || self.resolve_chatgpt_desktop_exe())
                .unwrap_or_else(|| {
                    self.app_data_local
                        .join("Microsoft")
                        .join("WindowsApps")
                        .join("chatgpt-desktop.exe")
                        .to_string_lossy()
                        .to_string()
                });
            let resolved_gemini = resolve_custom_or_detected(seat, || self.resolve_gemini_desktop_exe())
                .unwrap_or_else(|| {
                    self.app_data_local
                        .join("Google")
                        .join("Gemini")
                        .join("Gemini.exe")
                        .to_string_lossy()
                        .to_string()
                });
            let body = match seat.id.to_lowercase().as_str() {
                "claude-desktop" => format!(
                    "$env:HTTPS_PROXY='{}'\r\n$env:HTTP_PROXY='{}'\r\n$env:ALL_PROXY='{}'\r\n$env:NO_PROXY='{}'\r\n$exe = \"$env:LOCALAPPDATA\\AnthropicClaude\\Claude.exe\"\r\nif (Test-Path $exe) {{ Start-Process -FilePath $exe -ArgumentList '--proxy-server={}','--proxy-bypass-list={}','--force-webrtc-ip-handling-policy=disable_non_proxied_udp' }} else {{ Write-Host '未在默认目录找到 Claude.exe' }}\r\n",
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&socks),
                    escape_pwsh_single(&no_proxy),
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&bypass)
                ),
                "chatgpt-desktop" => format!(
                    "$env:HTTPS_PROXY='{}'\r\n$env:HTTP_PROXY='{}'\r\n$env:ALL_PROXY='{}'\r\n$env:NO_PROXY='{}'\r\n$exe = '{}'\r\nif (Test-Path $exe) {{ Start-Process -FilePath $exe -ArgumentList '--proxy-server={}','--proxy-bypass-list={}','--force-webrtc-ip-handling-policy=disable_non_proxied_udp' }} else {{ Write-Host '未找到 ChatGPT Desktop' }}\r\n",
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&socks),
                    escape_pwsh_single(&no_proxy),
                    escape_pwsh_single(&resolved_gpt),
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&bypass)
                ),
                "gemini-desktop" => format!(
                    "# Google Gemini Desktop 官方禁止 --proxy-server 命令行参数，改用环境变量 + WebRTC 防护启动\r\n$env:HTTPS_PROXY='{}'\r\n$env:HTTP_PROXY='{}'\r\n$env:ALL_PROXY='{}'\r\n$env:NO_PROXY='{}'\r\n$exe = '{}'\r\nif (Test-Path $exe) {{ Start-Process -FilePath $exe -ArgumentList '--force-webrtc-ip-handling-policy=disable_non_proxied_udp' }} else {{ Write-Host '未找到 Gemini Desktop' }}\r\n",
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&socks),
                    escape_pwsh_single(&no_proxy),
                    escape_pwsh_single(&resolved_gemini)
                ),
                _ => format!(
                    "$env:HTTPS_PROXY='{}'\r\n$env:HTTP_PROXY='{}'\r\n$env:ALL_PROXY='{}'\r\n$env:NO_PROXY='{}'\r\nWrite-Host '[Agent Proxy Hub] {} 独立出口已就绪 ({})' -ForegroundColor Cyan\r\nWrite-Host '直接运行: {}' -ForegroundColor Green\r\n",
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&socks),
                    escape_pwsh_single(&no_proxy),
                    escape_pwsh_single(&seat.name),
                    escape_pwsh_single(&http),
                    escape_pwsh_single(&cli)
                ),
            };
            write_utf8_bom(&path, &body).map_err(|e| e.to_string())?;
        }
        Ok(format!("已为 {} 生成独立隔离启动器 ({http})", seat.name))
    }

    fn restore_generic_launcher_takeover(&self, seat: &AppSeat) -> Result<String, String> {
        let _ = fs::remove_file(self.get_generic_launcher_path(&seat.id));
        Ok(format!("已移除 {} 托管启动脚本", seat.name))
    }

    fn update_json_object_with_backup(
        &self,
        backup_key: &str,
        target_path: &Path,
        nested_path: &[&str],
        updates: &[(String, Value)],
    ) -> Result<(), String> {
        fs::create_dir_all(&self.backup_dir).map_err(|e| e.to_string())?;
        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }

        let file_existed = target_path.is_file();
        let raw_before = if file_existed {
            fs::read_to_string(target_path).map_err(|e| e.to_string())?
        } else {
            "{}\n".to_string()
        };

        let mut root_val = if file_existed && !raw_before.trim().is_empty() {
            parse_jsonc(&raw_before)
                .filter(|v| v.is_object())
                .ok_or_else(|| format!("目标文件不是合法 JSON 对象: {}", target_path.display()))?
        } else {
            json!({})
        };

        let mut cur = &mut root_val;
        for &seg in nested_path {
            let obj = cur
                .as_object_mut()
                .ok_or_else(|| format!("配置键 '{seg}' 所在父节点不是对象"))?;
            if !obj.contains_key(seg) {
                obj.insert(seg.to_string(), json!({}));
            }
            cur = obj.get_mut(seg).unwrap();
            if !cur.is_object() {
                return Err(format!("配置键 '{seg}' 不是对象，已中止写入以保护原文件"));
            }
        }
        let target_obj = cur.as_object().unwrap();

        let backup_file = self.backup_dir.join(format!("{backup_key}.backup.json"));
        if !backup_file.exists() {
            let mut keys_map = HashMap::new();
            for (k, _) in updates {
                match target_obj.get(k) {
                    Some(existing) => {
                        keys_map.insert(
                            k.clone(),
                            BackupEntry {
                                existed: true,
                                raw_json: serde_json::to_string(existing).ok(),
                            },
                        );
                    }
                    None => {
                        keys_map.insert(
                            k.clone(),
                            BackupEntry {
                                existed: false,
                                raw_json: None,
                            },
                        );
                    }
                }
            }
            let bak = JsonTakeoverBackup {
                target_path: target_path.to_string_lossy().to_string(),
                file_existed_before: file_existed,
                keys: keys_map,
            };
            let bak_json = serde_json::to_string_pretty(&bak).map_err(|e| e.to_string())?;
            fs::write(&backup_file, bak_json).map_err(|e| e.to_string())?;
        }

        if let Some(patched) = try_patch_object_in_place(&raw_before, nested_path, updates) {
            fs::write(target_path, patched).map_err(|e| e.to_string())?;
            return Ok(());
        }

        // 兜底标准 JSON 写入
        let target_mut = cur.as_object_mut().unwrap();
        for (k, v) in updates {
            target_mut.insert(k.clone(), v.clone());
        }
        let fallback_json = serde_json::to_string_pretty(&root_val).map_err(|e| e.to_string())?;
        fs::write(target_path, fallback_json).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn restore_json_object_from_backup(
        &self,
        backup_key: &str,
        nested_path: &[&str],
    ) -> Result<bool, String> {
        let backup_file = self.backup_dir.join(format!("{backup_key}.backup.json"));
        if !backup_file.is_file() {
            return Ok(false);
        }
        let bak: JsonTakeoverBackup = serde_json::from_str(
            &fs::read_to_string(&backup_file).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        if bak.target_path.trim().is_empty() {
            return Ok(false);
        }

        let target_path = PathBuf::from(&bak.target_path);
        if target_path.is_file() {
            let raw_current = fs::read_to_string(&target_path).map_err(|e| e.to_string())?;
            if let Some(restored) =
                try_restore_properties_in_place(&raw_current, nested_path, &bak.keys)
            {
                if !bak.file_existed_before && is_empty_json_object(&restored) {
                    let _ = fs::remove_file(&target_path);
                } else {
                    fs::write(&target_path, restored).map_err(|e| e.to_string())?;
                }
            } else if let Some(mut root_val) = parse_jsonc(&raw_current) {
                let mut cur = Some(&mut root_val);
                for &seg in nested_path {
                    cur = cur.and_then(|v| v.as_object_mut()).and_then(|o| o.get_mut(seg));
                }
                if let Some(target_obj) = cur.and_then(|v| v.as_object_mut()) {
                    for (k, entry) in &bak.keys {
                        if !entry.existed {
                            target_obj.remove(k);
                        } else if let Some(ref raw_j) = entry.raw_json {
                            if let Some(v) = parse_jsonc(raw_j) {
                                target_obj.insert(k.clone(), v);
                            }
                        } else {
                            target_obj.insert(k.clone(), Value::Null);
                        }
                    }
                    let is_empty_root = root_val
                        .as_object()
                        .is_some_and(|m| m.is_empty());
                    if !bak.file_existed_before && is_empty_root {
                        let _ = fs::remove_file(&target_path);
                    } else if let Ok(s) = serde_json::to_string_pretty(&root_val) {
                        fs::write(&target_path, s).map_err(|e| e.to_string())?;
                    }
                }
            }
        }

        let _ = fs::remove_file(&backup_file);
        Ok(true)
    }

    fn write_mac_launcher_script(
        &self,
        seat: &AppSeat,
        title: &str,
        cli_hint: &str,
        profile_dir: Option<&str>,
        extra_env: Option<&std::collections::BTreeMap<String, String>>,
        profile_banner: Option<&str>,
    ) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.launchers_dir).map_err(|e| e.to_string())?;
        let safe_id: String = seat
            .id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let has_secrets = extra_env.is_some_and(|m| !m.is_empty());
        let path = if has_secrets {
            let mut rnd = [0u8; 8];
            rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut rnd);
            let hex: String = rnd.iter().map(|b| format!("{b:02x}")).collect();
            self.launchers_dir
                .join(format!("open-{safe_id}-{hex}.command"))
        } else {
            self.launchers_dir.join(format!("open-{safe_id}.command"))
        };
        let proxy_http = format!("http://127.0.0.1:{}", seat.local_port);
        let proxy_socks = format!("socks5h://127.0.0.1:{}", seat.local_port);
        let mut no_proxy = build_effective_no_proxy(seat, true);
        if let Some(env_map) = extra_env {
            for (k, v) in env_map {
                if k.ends_with("_BASE_URL") {
                    if let Some(local_host) = crate::multi_accounts::is_local_or_private_api_base_url(v) {
                        if !no_proxy
                            .split(',')
                            .any(|item| item.trim().eq_ignore_ascii_case(&local_host))
                        {
                            if !no_proxy.is_empty() {
                                no_proxy.push(',');
                            }
                            no_proxy.push_str(&local_host);
                        }
                    }
                }
            }
        }

        let mut extra_exports = match profile_dir {
            Some(pd) => {
                let esc = escape_bash_double(pd);
                format!(
                    "export CLAUDE_CONFIG_DIR=\"{esc}\"\nexport CODEX_HOME=\"{esc}\"\nexport GEMINI_CLI_HOME=\"{esc}\"\nexport XDG_CONFIG_HOME=\"{esc}\"\n"
                )
            }
            None => String::new(),
        };
        if let Some(env_map) = extra_env {
            for (k, v) in env_map {
                if crate::phase4_accounts::is_safe_env_var_name(k) {
                    extra_exports.push_str(&format!("export {k}=\"{}\"\n", escape_bash_double(v)));
                }
            }
        }
        if let Some(banner) = profile_banner.filter(|s| !s.trim().is_empty()) {
            extra_exports.push_str(&format!(
                "echo \"[Agent Proxy Hub] {}\"\n",
                escape_bash_double(banner)
            ));
        }
        let self_cleanup = if extra_env.is_some_and(|m| !m.is_empty()) {
            "rm -f \"$0\" 2>/dev/null || true\n"
        } else {
            ""
        };
        let script = format!(
            "#!/bin/bash\nexport HTTP_PROXY=\"{}\"\nexport HTTPS_PROXY=\"{}\"\nexport ALL_PROXY=\"{}\"\nexport NO_PROXY=\"{}\"\n{}{}echo \"[Agent Proxy Hub] {} 独立专线已挂载 -> {}\"\necho \"输入 {} 即可走专属出口通道。\"\nexec $SHELL -l\n",
            escape_bash_double(&proxy_http),
            escape_bash_double(&proxy_http),
            escape_bash_double(&proxy_socks),
            escape_bash_double(&no_proxy),
            extra_exports,
            self_cleanup,
            escape_bash_double(title),
            escape_bash_double(&proxy_http),
            escape_bash_double(cli_hint)
        );
        if has_secrets {
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o700);
            }
            use std::io::Write;
            let mut f = opts.open(&path).map_err(|e| e.to_string())?;
            f.write_all(script.as_bytes()).map_err(|e| e.to_string())?;
            let _ = f.sync_all();
        } else {
            fs::write(&path, script).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o700));
            }
            #[cfg(not(unix))]
            ensure_unix_executable(&path);
        }
        Ok(path)
    }

    fn get_claude_settings_path(&self) -> PathBuf {
        self.user_home.join(".claude").join("settings.json")
    }

    fn get_vscode_ide_settings_path(&self, spec: &VsCodeIdeSpec) -> PathBuf {
        if self.is_macos {
            self.user_home
                .join("Library")
                .join("Application Support")
                .join(spec.roaming_folder_name)
                .join("User")
                .join("settings.json")
        } else {
            self.app_data_roaming
                .join(spec.roaming_folder_name)
                .join("User")
                .join("settings.json")
        }
    }

    fn get_zed_settings_path(&self) -> PathBuf {
        if !self.is_macos {
            let win_dir = self.app_data_roaming.join("Zed");
            if win_dir.join("settings.json").is_file() || win_dir.is_dir() {
                return win_dir.join("settings.json");
            }
        }
        self.user_home.join(".config").join("zed").join("settings.json")
    }

    fn get_antigravity_ide_settings_path(&self) -> PathBuf {
        if self.is_macos {
            self.user_home
                .join("Library")
                .join("Application Support")
                .join("Antigravity")
                .join("User")
                .join("settings.json")
        } else {
            self.app_data_roaming
                .join("Antigravity")
                .join("User")
                .join("settings.json")
        }
    }

    fn get_antigravity_zh_launch_script_path(&self) -> PathBuf {
        self.app_data_local
            .join("Antigravity-Zh-Auto")
            .join("run-launch.ps1")
    }

    fn get_antigravity_proxy_launcher_path(&self) -> PathBuf {
        self.launchers_dir.join(if self.is_macos {
            "Start-Antigravity-Proxy.command"
        } else {
            "Start-Antigravity-Proxy.cmd"
        })
    }

    fn get_codex_launcher_path(&self) -> PathBuf {
        self.launchers_dir.join(if self.is_macos {
            "Start-Codex-Proxy.command"
        } else {
            "Start-Codex-Proxy.ps1"
        })
    }

    fn get_generic_launcher_path(&self, seat_id: &str) -> PathBuf {
        let safe = SAFE_ID_RE.replace_all(seat_id, "_");
        self.launchers_dir.join(if self.is_macos {
            format!("launch-{safe}.sh")
        } else {
            format!("launch-{safe}.ps1")
        })
    }

    fn resolve_antigravity_exe(&self) -> Option<String> {
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        for p in [
            self.app_data_local
                .join("Programs")
                .join("antigravity")
                .join("Antigravity.exe"),
            PathBuf::from(&pf).join("Antigravity").join("Antigravity.exe"),
        ] {
            if p.is_file() {
                return Some(p.to_string_lossy().to_string());
            }
        }
        None
    }

    fn resolve_vscode_ide_exe(&self, spec: &VsCodeIdeSpec) -> Option<String> {
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        for p in [
            self.app_data_local
                .join("Programs")
                .join(spec.win_install_subdir)
                .join(spec.win_exe_name),
            self.app_data_local
                .join("Programs")
                .join(spec.roaming_folder_name)
                .join(spec.win_exe_name),
            PathBuf::from(&pf)
                .join(spec.win_install_subdir)
                .join(spec.win_exe_name),
            PathBuf::from(&pf)
                .join(spec.roaming_folder_name)
                .join(spec.win_exe_name),
        ] {
            if p.is_file() {
                return Some(p.to_string_lossy().to_string());
            }
        }
        None
    }

    fn resolve_zed_exe(&self) -> Option<String> {
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        for p in [
            self.app_data_local.join("Programs").join("Zed").join("Zed.exe"),
            self.app_data_local.join("Zed").join("bin").join("zed.exe"),
            PathBuf::from(&pf).join("Zed").join("Zed.exe"),
        ] {
            if p.is_file() {
                return Some(p.to_string_lossy().to_string());
            }
        }
        None
    }

    fn resolve_claude_desktop_exe(&self) -> Option<String> {
        for p in [
            self.app_data_local.join("AnthropicClaude").join("Claude.exe"),
            self.app_data_local
                .join("Programs")
                .join("claude-desktop")
                .join("Claude.exe"),
            self.app_data_local
                .join("Programs")
                .join("Claude")
                .join("Claude.exe"),
        ] {
            if p.is_file() {
                return Some(p.to_string_lossy().to_string());
            }
        }
        None
    }

    fn resolve_chatgpt_desktop_exe(&self) -> Option<String> {
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        resolve_chatgpt_desktop_executable(&self.app_data_local, Path::new(&pf))
    }

    fn resolve_gemini_desktop_exe(&self) -> Option<String> {
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        resolve_gemini_desktop_executable(&self.app_data_local, Path::new(&pf))
    }

    fn resolve_gemini_native_target(&self, seat: &AppSeat) -> Option<String> {
        if let Some(custom) = seat.custom_executable_path.as_deref() {
            let trimmed = custom.trim().trim_matches('"');
            if !trimmed.is_empty() && Path::new(trimmed).exists() {
                let stem = Path::new(trimmed)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                if !is_chromium_host_stem(stem) {
                    return Some(trimmed.to_string());
                }
            }
        }
        if self.is_macos {
            let mac_candidates = [
                PathBuf::from("/Applications/Gemini.app"),
                self.user_home.join("Applications").join("Gemini.app"),
            ];
            for p in mac_candidates {
                if p.exists() {
                    return Some(p.to_string_lossy().to_string());
                }
            }
            None
        } else {
            self.resolve_gemini_desktop_exe()
        }
    }

    fn resolve_chromium_host(&self, seat: &AppSeat) -> Option<(String, &'static str)> {
        if let Some(custom) = seat.custom_executable_path.as_deref() {
            let trimmed = custom.trim().trim_matches('"');
            if !trimmed.is_empty() && Path::new(trimmed).is_file() {
                let stem = Path::new(trimmed)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                if is_chromium_host_stem(stem) {
                    let label = if stem.to_ascii_lowercase().contains("edge") {
                        "Microsoft Edge"
                    } else if stem.to_ascii_lowercase().contains("brave") {
                        "Brave"
                    } else {
                        "Google Chrome"
                    };
                    return Some((trimmed.to_string(), label));
                }
            }
        }
        if self.is_macos {
            resolve_chromium_app_host_executable(
                &self.user_home.join("Applications"),
                Path::new("/Applications"),
                Path::new("/Applications"),
                true,
            )
        } else {
            let pf =
                std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
            let pf86 = std::env::var("ProgramFiles(x86)")
                .unwrap_or_else(|_| r"C:\Program Files (x86)".to_string());
            resolve_chromium_app_host_executable(
                &self.app_data_local,
                Path::new(&pf),
                Path::new(&pf86),
                false,
            )
        }
    }

    fn get_gemini_container_default_profile_dir(&self) -> PathBuf {
        self.user_home
            .join(".agent-proxy-hub")
            .join("profiles")
            .join("gemini-desktop")
            .join("default")
    }

    fn current_clash_probe_overrides(&self) -> ClashProbeOverrides {
        let explicit = self
            .clash_probe_overrides
            .lock()
            .ok()
            .and_then(|g| g.clone());
        match explicit {
            Some(ov) => ov,
            None => ClashProbeOverrides {
                // 测试自定义 app_data_roaming 时默认关闭宿主机命名管道枚举，100% 隔离真机环境
                disable_os_pipe_enumeration: self.has_custom_roaming,
                ..ClashProbeOverrides::default()
            },
        }
    }

    fn probe_clash_env(&self) -> ClashEnvironment {
        let ov = self.current_clash_probe_overrides();
        probe_clash_environment(&self.user_home, &self.app_data_roaming, self.is_macos, Some(&ov))
    }

    fn inspect_gemini_desktop(&self, seat: &AppSeat, expected_proxy: &str) -> SeatTakeoverStatus {
        let proc_tokens = resolve_running_check_tokens("gemini-desktop");
        let running = (self.process_checker)(proc_tokens);
        let clash_env = self.probe_clash_env();
        let native_target = self.resolve_gemini_native_target(seat);
        let chromium_host = self.resolve_chromium_host(seat);
        let launcher_path = self.get_generic_launcher_path(&seat.id);
        let launcher_matched = fs::read_to_string(&launcher_path)
            .map(|c| c.to_ascii_lowercase().contains(&expected_proxy.to_ascii_lowercase()))
            .unwrap_or(false);

        let use_mode_a = clash_env.recommended_mode == GeminiRoutingMode::ClashNativeBridge
            && native_target.is_some();

        if use_mode_a {
            let client_label = clash_env
                .client_name
                .as_deref()
                .unwrap_or("Clash / Mihomo");
            let taken_over = clash_env.bridged_port == Some(seat.local_port);
            let target_path = clash_env
                .paths
                .as_ref()
                .map(|p| p.runtime_yaml_path.to_string_lossy().to_string())
                .or_else(|| Some(launcher_path.to_string_lossy().to_string()));
            let hint = if taken_over {
                format!(
                    "{}；已注入 APH-Gemini-Desktop -> 127.0.0.1:{}（含防环路直连守卫），原版客户端流量直通本席位专线。",
                    clash_env.summary_reason, seat.local_port
                )
            } else {
                format!(
                    "{}；点击「一键接管」或「专线启动」将自动无损热桥接至 :{} 并拉起原版 Gemini。",
                    clash_env.summary_reason, seat.local_port
                )
            };
            SeatTakeoverStatus {
                seat_id: seat.id.clone(),
                is_process_running: running,
                supports_config_takeover: true,
                is_taken_over: taken_over,
                mode_summary: format!("智能双模 · 模式 A（{client_label} 进程热桥接 · 原版客户端）"),
                target_path,
                launch_executable: native_target,
                status_hint: hint,
            }
        } else {
            let host_label = chromium_host
                .as_ref()
                .map(|(_, l)| *l)
                .unwrap_or("Chromium");
            let reason_prefix = if clash_env.recommended_mode == GeminiRoutingMode::ClashNativeBridge
                && native_target.is_none()
            {
                "未检测到本机官方 Gemini 客户端安装目录，自动采用独立桌面容器模式".to_string()
            } else {
                clash_env.summary_reason
            };
            let hint = if launcher_matched {
                format!(
                    "{reason_prefix}；已就绪 {host_label} 独立桌面容器 ({expected_proxy})，免开全局代理直连专线且独立持久保存登录态。"
                )
            } else {
                format!(
                    "{reason_prefix}；点击「一键接管」或「专线启动」即以无框桌面容器直连 {expected_proxy}（不影响日常浏览器）。"
                )
            };
            SeatTakeoverStatus {
                seat_id: seat.id.clone(),
                is_process_running: running,
                supports_config_takeover: true,
                is_taken_over: launcher_matched,
                mode_summary: format!("智能双模 · 模式 B（{host_label} 独立桌面容器直连 · 免 Clash）"),
                target_path: Some(launcher_path.to_string_lossy().to_string()),
                launch_executable: chromium_host
                    .map(|(p, _)| p)
                    .or(native_target)
                    .or_else(|| Some(launcher_path.to_string_lossy().to_string())),
                status_hint: hint,
            }
        }
    }

    fn write_gemini_container_launcher_script(&self, seat: &AppSeat) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.launchers_dir).map_err(|e| e.to_string())?;
        let profile_dir = self.get_gemini_container_default_profile_dir();
        fs::create_dir_all(&profile_dir).map_err(|e| e.to_string())?;

        let path = self.get_generic_launcher_path(&seat.id);
        let http = format!("http://127.0.0.1:{}", seat.local_port);
        let socks = format!("socks5h://127.0.0.1:{}", seat.local_port);
        let no_proxy = build_effective_no_proxy(seat, self.is_macos);
        let bypass = build_chromium_bypass_list(&no_proxy);
        let container_args =
            build_gemini_chromium_container_args(&profile_dir, &http, &bypass, true);

        if self.is_macos {
            let host_exe = self
                .resolve_chromium_host(seat)
                .map(|(p, _)| p)
                .unwrap_or_else(|| {
                    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_string()
                });
            let quoted_args: Vec<String> = container_args
                .iter()
                .map(|a| format!("\"{}\"", escape_bash_double(a)))
                .collect();
            let body = format!(
                "#!/usr/bin/env bash\n# Agent Proxy Hub — Gemini Desktop 独立桌面容器直连启动器（免全局代理，原版 Gemini 严禁传 --proxy-server）\nexport HTTPS_PROXY=\"{}\"\nexport HTTP_PROXY=\"{}\"\nexport ALL_PROXY=\"{}\"\nexport NO_PROXY=\"{}\"\nexec \"{}\" {}\n",
                escape_bash_double(&http),
                escape_bash_double(&http),
                escape_bash_double(&socks),
                escape_bash_double(&no_proxy),
                escape_bash_double(&host_exe),
                quoted_args.join(" ")
            );
            fs::write(&path, body).map_err(|e| e.to_string())?;
            ensure_unix_executable(&path);
        } else {
            let host_exe = self
                .resolve_chromium_host(seat)
                .map(|(p, _)| p)
                .unwrap_or_else(|| {
                    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".to_string()
                });
            let ps_args: Vec<String> = container_args
                .iter()
                .map(|a| format!("'{}'", escape_pwsh_single(a)))
                .collect();
            let body = format!(
                "# Agent Proxy Hub — Gemini Desktop 独立桌面容器直连启动器（免系统代理/Clash，绝不篡改原版 Gemini.exe）\r\n$env:HTTPS_PROXY='{}'\r\n$env:HTTP_PROXY='{}'\r\n$env:ALL_PROXY='{}'\r\n$env:NO_PROXY='{}'\r\n$hostExe = '{}'\r\nif (Test-Path $hostExe) {{\r\n  Start-Process -FilePath $hostExe -ArgumentList {}\r\n}} else {{\r\n  Write-Host '未在默认路径找到 Chrome / Edge 浏览器宿主' -ForegroundColor Yellow\r\n}}\r\n",
                escape_pwsh_single(&http),
                escape_pwsh_single(&http),
                escape_pwsh_single(&socks),
                escape_pwsh_single(&no_proxy),
                escape_pwsh_single(&host_exe),
                ps_args.join(",")
            );
            write_utf8_bom(&path, &body).map_err(|e| e.to_string())?;
        }
        Ok(path)
    }

    fn enable_gemini_desktop_takeover(&self, seat: &AppSeat) -> Result<String, String> {
        self.write_gemini_container_launcher_script(seat)?;
        let clash_env = self.probe_clash_env();
        let native_target = self.resolve_gemini_native_target(seat);

        if clash_env.recommended_mode == GeminiRoutingMode::ClashNativeBridge
            && native_target.is_some()
        {
            let outcome = apply_clash_gemini_bridge(
                &clash_env,
                &self.backup_dir,
                seat.local_port,
                self.is_macos,
            )?;
            return Ok(outcome.message);
        }

        // 若此前曾在 Clash 中写入过旧端口的受控块，顺带同步更新端口以防后续用户开启 Clash 时端口不一致
        if clash_env.bridged_port.is_some() && clash_env.bridged_port != Some(seat.local_port) {
            let _ = apply_clash_gemini_bridge(
                &clash_env,
                &self.backup_dir,
                seat.local_port,
                self.is_macos,
            );
        }

        let host_label = self
            .resolve_chromium_host(seat)
            .map(|(_, l)| l)
            .unwrap_or("Chromium");
        Ok(format!(
            "已启用 Gemini Desktop 独立桌面容器直连模式（{host_label} -> 127.0.0.1:{}，免开系统代理与 Clash 即可直通专线）",
            seat.local_port
        ))
    }

    fn restore_gemini_desktop_takeover(&self, seat: &AppSeat) -> Result<String, String> {
        let _ = fs::remove_file(self.get_generic_launcher_path(&seat.id));
        let ov = self.current_clash_probe_overrides();
        let clash_res = restore_clash_gemini_bridge(
            &self.user_home,
            &self.app_data_roaming,
            &self.backup_dir,
            self.is_macos,
            Some(&ov),
        )?;
        if clash_res.changed_files {
            Ok(format!("{}，并清理了独立容器启动脚本", clash_res.message))
        } else {
            Ok("已还原 Gemini Desktop 默认状态并移除托管启动器".to_string())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_gemini_desktop_dual_mode(
        &self,
        seat: &AppSeat,
        proxy_http: &str,
        proxy_socks: &str,
        no_proxy: &str,
        bypass_list: &str,
        clean_profile: Option<&str>,
        extra_args: Option<&str>,
        working_directory: Option<&str>,
        inject_webrtc_guard: bool,
        exit_timezone: Option<&str>,
    ) -> (bool, String) {
        let mut fallback_notice: Option<String> = None;

        // 仅在非多开隔离实例时评估模式 A（Clash 进程级无损热桥接 + 原版官方客户端）
        if clean_profile.is_none() {
            let clash_env = self.probe_clash_env();
            if clash_env.recommended_mode == GeminiRoutingMode::ClashNativeBridge {
                if let Some(native_target) = self.resolve_gemini_native_target(seat) {
                    let bridge_ready = if clash_env.bridged_port == Some(seat.local_port) {
                        Ok(())
                    } else {
                        apply_clash_gemini_bridge(
                            &clash_env,
                            &self.backup_dir,
                            seat.local_port,
                            self.is_macos,
                        )
                        .map(|_| ())
                    };

                    match bridge_ready {
                        Ok(()) => {
                            self.invalidate_process_caches();
                            let spawn_res = if self.is_macos {
                                let mut cmd = Command::new("open");
                                cmd.args(["-n", "-a", &native_target, "--args"]);
                                if inject_webrtc_guard {
                                    cmd.arg(
                                        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                                    );
                                }
                                append_split_args(&mut cmd, extra_args);
                                apply_proxy_env(
                                    &mut cmd,
                                    proxy_http,
                                    proxy_socks,
                                    no_proxy,
                                    exit_timezone,
                                );
                                cmd.spawn()
                            } else {
                                let mut cmd = Command::new(&native_target);
                                if let Some(wd) = working_directory.filter(|d| Path::new(d).is_dir())
                                {
                                    cmd.current_dir(wd);
                                }
                                if inject_webrtc_guard {
                                    cmd.arg(
                                        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                                    );
                                }
                                append_split_args(&mut cmd, extra_args);
                                apply_proxy_env(
                                    &mut cmd,
                                    proxy_http,
                                    proxy_socks,
                                    no_proxy,
                                    exit_timezone,
                                );
                                cmd.spawn()
                            };

                            match spawn_res {
                                Ok(_) => {
                                    let client_label = clash_env
                                        .client_name
                                        .as_deref()
                                        .unwrap_or("Clash");
                                    return (
                                        true,
                                        format!(
                                            "已通过 {client_label} 进程级热桥接 (127.0.0.1:{}) 拉起原版 Gemini Desktop",
                                            seat.local_port
                                        ),
                                    );
                                }
                                Err(e) => {
                                    fallback_notice = Some(format!(
                                        "原版 Gemini 启动失败 ({e})，已自动切换独立桌面容器"
                                    ));
                                }
                            }
                        }
                        Err(e) => {
                            fallback_notice = Some(format!(
                                "Clash 热桥接未就绪 ({e})，已自动降级为独立桌面容器直连"
                            ));
                        }
                    }
                }
            }
        }

        // 模式 B：Chromium 独立桌面容器直连（免系统代理/Clash，或用于多开隔离实例）
        let target_profile_dir = match clean_profile {
            Some(pd) => PathBuf::from(pd),
            None => {
                let _ = self.write_gemini_container_launcher_script(seat);
                self.get_gemini_container_default_profile_dir()
            }
        };
        if let Err(e) = fs::create_dir_all(&target_profile_dir) {
            return (
                false,
                format!("创建 Gemini 独立桌面容器数据目录失败: {e}"),
            );
        }

        let Some((host_exe, host_label)) = self.resolve_chromium_host(seat) else {
            return (
                false,
                "未检测到本机 Chrome / Edge / Brave 浏览器宿主；可在「应用接管 & CLI」指定浏览器可执行路径，或开启 Clash 系统代理/TUN 使用原版客户端。"
                    .to_string(),
            );
        };

        let container_args = build_gemini_chromium_container_args(
            &target_profile_dir,
            proxy_http,
            bypass_list,
            inject_webrtc_guard,
        );
        let mut cmd = Command::new(&host_exe);
        if let Some(wd) = working_directory.filter(|d| Path::new(d).is_dir()) {
            cmd.current_dir(wd);
        }
        cmd.args(&container_args);
        append_split_args(&mut cmd, extra_args);
        apply_proxy_env(&mut cmd, proxy_http, proxy_socks, no_proxy, exit_timezone);

        self.invalidate_process_caches();
        match cmd.spawn() {
            Ok(_) => {
                let suffix = if clean_profile.is_some() {
                    "（多开账号独立隔离实例）"
                } else {
                    "（免全局代理，独立保存登录态）"
                };
                let msg = match fallback_notice {
                    Some(prefix) => format!(
                        "{prefix}：已通过 {host_label} 直连 :{} 启动 Gemini Desktop{suffix}",
                        seat.local_port
                    ),
                    None => format!(
                        "已通过 {host_label} 独立桌面容器直连 :{} 启动 Gemini Desktop{suffix}",
                        seat.local_port
                    ),
                };
                (true, msg)
            }
            Err(e) => (
                false,
                format!("启动 Gemini Desktop 独立桌面容器 ({host_label}) 失败: {e}"),
            ),
        }
    }
}

fn parse_app_version_dir(name: &str) -> Option<Vec<u64>> {
    let rest = name
        .strip_prefix("app-")
        .or_else(|| name.strip_prefix("APP-"))?;
    let parts: Vec<u64> = rest
        .split('.')
        .map(|seg| seg.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

/// 按跨平台优先级探测可用作独立桌面容器（`--app` 模式）的 Chromium 内核浏览器：
/// `Google Chrome` > `Microsoft Edge` > `Brave`。
pub fn resolve_chromium_app_host_executable(
    app_data_local: &Path,
    program_files: &Path,
    program_files_x86: &Path,
    is_macos: bool,
) -> Option<(String, &'static str)> {
    if is_macos {
        let mac_candidates: [(PathBuf, &'static str); 6] = [
            (
                program_files
                    .join("Google Chrome.app")
                    .join("Contents/MacOS/Google Chrome"),
                "Google Chrome",
            ),
            (
                app_data_local
                    .join("Google Chrome.app")
                    .join("Contents/MacOS/Google Chrome"),
                "Google Chrome",
            ),
            (
                program_files
                    .join("Microsoft Edge.app")
                    .join("Contents/MacOS/Microsoft Edge"),
                "Microsoft Edge",
            ),
            (
                app_data_local
                    .join("Microsoft Edge.app")
                    .join("Contents/MacOS/Microsoft Edge"),
                "Microsoft Edge",
            ),
            (
                program_files
                    .join("Brave Browser.app")
                    .join("Contents/MacOS/Brave Browser"),
                "Brave",
            ),
            (
                app_data_local
                    .join("Brave Browser.app")
                    .join("Contents/MacOS/Brave Browser"),
                "Brave",
            ),
        ];
        for (path, label) in mac_candidates {
            if path.is_file() {
                return Some((path.to_string_lossy().to_string(), label));
            }
        }
        return None;
    }

    let win_candidates: [(PathBuf, &'static str); 9] = [
        (
            program_files
                .join("Google")
                .join("Chrome")
                .join("Application")
                .join("chrome.exe"),
            "Google Chrome",
        ),
        (
            program_files_x86
                .join("Google")
                .join("Chrome")
                .join("Application")
                .join("chrome.exe"),
            "Google Chrome",
        ),
        (
            app_data_local
                .join("Google")
                .join("Chrome")
                .join("Application")
                .join("chrome.exe"),
            "Google Chrome",
        ),
        (
            program_files_x86
                .join("Microsoft")
                .join("Edge")
                .join("Application")
                .join("msedge.exe"),
            "Microsoft Edge",
        ),
        (
            program_files
                .join("Microsoft")
                .join("Edge")
                .join("Application")
                .join("msedge.exe"),
            "Microsoft Edge",
        ),
        (
            app_data_local
                .join("Microsoft")
                .join("Edge")
                .join("Application")
                .join("msedge.exe"),
            "Microsoft Edge",
        ),
        (
            app_data_local
                .join("BraveSoftware")
                .join("Brave-Browser")
                .join("Application")
                .join("brave.exe"),
            "Brave",
        ),
        (
            program_files
                .join("BraveSoftware")
                .join("Brave-Browser")
                .join("Application")
                .join("brave.exe"),
            "Brave",
        ),
        (
            program_files_x86
                .join("BraveSoftware")
                .join("Brave-Browser")
                .join("Application")
                .join("brave.exe"),
            "Brave",
        ),
    ];

    for (path, label) in win_candidates {
        if path.is_file() {
            return Some((path.to_string_lossy().to_string(), label));
        }
    }
    None
}

/// 构造 Gemini Desktop 独立桌面容器启动参数（强制独立 `user-data-dir` 与独立网络栈代理端口）
pub fn build_gemini_chromium_container_args(
    profile_dir: &Path,
    proxy_http: &str,
    bypass_list: &str,
    inject_webrtc_guard: bool,
) -> Vec<String> {
    let mut args = vec![
        "--app=https://gemini.google.com".to_string(),
        format!("--user-data-dir={}", profile_dir.to_string_lossy()),
        format!("--proxy-server={proxy_http}"),
        format!("--proxy-bypass-list={bypass_list}"),
    ];
    if inject_webrtc_guard {
        args.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_string());
    }
    args.push("--no-first-run".to_string());
    args.push("--no-default-browser-check".to_string());
    args
}

/// 严格判断浏览器进程命令行是否为 APH 专属隔离的 Gemini Desktop 顶层容器主进程（绝不误匹配日常浏览器或 `--type=` 子进程）
pub fn is_gemini_chromium_container_cmdline(cmd_parts: &[String]) -> bool {
    if cmd_parts.is_empty() {
        return false;
    }
    let joined = cmd_parts.join(" ").replace('\\', "/").to_ascii_lowercase();
    if joined.contains("--type=") {
        return false;
    }
    let has_isolated_gemini_profile =
        joined.contains("--user-data-dir=") && joined.contains("profiles/gemini-desktop");
    let has_explicit_app_container =
        joined.contains("--app=https://gemini.google.com") && joined.contains("--user-data-dir=");
    has_isolated_gemini_profile || has_explicit_app_container
}

fn is_chromium_host_stem(stem: &str) -> bool {
    matches!(
        stem.to_ascii_lowercase().as_str(),
        "chrome"
            | "msedge"
            | "brave"
            | "google chrome"
            | "microsoft edge"
            | "brave browser"
    )
}

/// 按优先级探测 Windows Google Gemini 桌面客户端可执行路径：
/// 优先选用最新版本的 Electron 实进程 `app-x.y.z\Gemini.exe`（确保 `--proxy-server` 等 Chromium 参数直达不被启动器吞掉），回退根目录 `Gemini.exe`。
pub fn resolve_gemini_desktop_executable(
    app_data_local: &Path,
    program_files: &Path,
) -> Option<String> {
    let base_dirs = [
        app_data_local.join("Google").join("Gemini"),
        app_data_local.join("Programs").join("Gemini"),
        program_files.join("Google").join("Gemini"),
        program_files.join("Gemini"),
    ];
    for base in &base_dirs {
        if let Ok(entries) = fs::read_dir(base) {
            let mut versioned: Vec<(Vec<u64>, PathBuf)> = entries
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if !p.is_dir() {
                        return None;
                    }
                    let name = p.file_name()?.to_str()?;
                    let ver = parse_app_version_dir(name)?;
                    let exe = p.join("Gemini.exe");
                    if exe.is_file() {
                        Some((ver, exe))
                    } else {
                        None
                    }
                })
                .collect();
            versioned.sort_by(|a, b| b.0.cmp(&a.0));
            if let Some((_, exe)) = versioned.into_iter().next() {
                return Some(exe.to_string_lossy().to_string());
            }
        }
        let root_exe = base.join("Gemini.exe");
        if root_exe.is_file() {
            return Some(root_exe.to_string_lossy().to_string());
        }
    }
    None
}

/// 按优先级探测 Windows ChatGPT / Codex 桌面端可执行路径（优先官方 MSIX AppExecutionAlias `chatgpt-desktop.exe`）
pub fn resolve_chatgpt_desktop_executable(
    app_data_local: &Path,
    program_files: &Path,
) -> Option<String> {
    for p in [
        app_data_local
            .join("Microsoft")
            .join("WindowsApps")
            .join("chatgpt-desktop.exe"),
        app_data_local
            .join("Microsoft")
            .join("WindowsApps")
            .join("chatgpt.exe"),
        app_data_local.join("Programs").join("ChatGPT").join("ChatGPT.exe"),
        app_data_local.join("OpenAI").join("ChatGPT").join("ChatGPT.exe"),
        program_files.join("ChatGPT").join("ChatGPT.exe"),
    ] {
        if p.is_file() {
            return Some(p.to_string_lossy().to_string());
        }
    }

    let win_apps = program_files.join("WindowsApps");
    if let Ok(entries) = fs::read_dir(&win_apps) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                name.starts_with("openai.chatgpt-desktop_") || name.starts_with("openai.codex_")
            })
            .collect();
        dirs.sort_by(|a, b| b.cmp(a));
        for d in dirs {
            let app_exe = d.join("app").join("ChatGPT.exe");
            if app_exe.is_file() {
                return Some(app_exe.to_string_lossy().to_string());
            }
            let root_exe = d.join("ChatGPT.exe");
            if root_exe.is_file() {
                return Some(root_exe.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// 判断 `codex.exe` 是否为 OpenAI ChatGPT Desktop (MSIX) 内置伴生子进程
pub fn is_bundled_desktop_codex_path(process_file_path: Option<&str>) -> bool {
    let Some(raw) = process_file_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let norm = raw.replace('/', "\\").to_lowercase();
    norm.contains(r"\windowsapps\openai.codex") || norm.ends_with(r"\app\resources\codex.exe")
}

/// 构造 Windows 交互式终端启动参数（PowerShell 脚本使用 UTF-16LE Base64 `-EncodedCommand`）
pub fn build_windows_interactive_shell_args(
    init_cmd: &str,
    ps_exe: &str,
    wt_alias_path: Option<&str>,
) -> (String, Vec<String>) {
    let utf16_bytes: Vec<u8> = init_cmd
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let encoded = BASE64.encode(utf16_bytes);
    if let Some(wt) = wt_alias_path.filter(|s| !s.trim().is_empty()) {
        (
            wt.to_string(),
            vec![
                "-w".to_string(),
                "new".to_string(),
                ps_exe.to_string(),
                "-NoExit".to_string(),
                "-NoProfile".to_string(),
                "-EncodedCommand".to_string(),
                encoded,
            ],
        )
    } else {
        (
            ps_exe.to_string(),
            vec![
                "-NoExit".to_string(),
                "-NoProfile".to_string(),
                "-EncodedCommand".to_string(),
                encoded,
            ],
        )
    }
}

pub fn build_effective_no_proxy(seat: &AppSeat, is_macos: bool) -> String {
    let _ = is_macos;
    let mut list: Vec<String> = vec![
        "localhost".into(),
        "127.0.0.1".into(),
        "::1".into(),
        "192.168.0.0/16".into(),
        "10.0.0.0/8".into(),
        "172.16.0.0/12".into(),
    ];

    if let Some(ref custom) = seat.custom_no_proxy {
        for raw in custom.split([',', ';', '\r', '\n']) {
            let item: String = raw
                .trim()
                .chars()
                .filter(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, '.' | ':' | '_' | '/' | '*' | '[' | ']' | '-')
                })
                .collect();
            if !item.is_empty() && !list.iter().any(|x| x.eq_ignore_ascii_case(&item)) {
                list.push(item);
            }
        }
    }
    list.join(",")
}

fn build_chromium_bypass_list(no_proxy: &str) -> String {
    let mut items = vec!["<-loopback>".to_string()];
    for part in no_proxy.split(',') {
        let mut p = part.trim().to_string();
        if p == "::1" {
            p = "[::1]".to_string();
        }
        if !p.is_empty() && !items.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
            items.push(p);
        }
    }
    items.join(";")
}

fn build_powershell_probe_block(port: i32, http: &str, socks: &str, no_proxy: &str) -> String {
    [
        MANAGED_BLOCK_START.to_string(),
        "try {".to_string(),
        "  $aphTcp = New-Object System.Net.Sockets.TcpClient".to_string(),
        format!("  $aphWait = $aphTcp.BeginConnect('127.0.0.1', {port}, $null, $null)"),
        "  if ($aphWait.AsyncWaitHandle.WaitOne(150) -and $aphTcp.Connected) {".to_string(),
        format!("    $env:HTTP_PROXY = '{}'", escape_pwsh_single(http)),
        format!("    $env:HTTPS_PROXY = '{}'", escape_pwsh_single(http)),
        format!("    $env:ALL_PROXY = '{}'", escape_pwsh_single(socks)),
        format!("    $env:NO_PROXY = '{}'", escape_pwsh_single(no_proxy)),
        "  }".to_string(),
        "  $aphTcp.Close()".to_string(),
        "} catch {}".to_string(),
        MANAGED_BLOCK_END.to_string(),
    ]
    .join("\r\n")
}

fn upsert_managed_block_in_powershell(raw: &str, block: &str) -> String {
    let cleaned = strip_managed_block(raw);
    if let Some(m) = ERROR_ACTION_RE.find(&cleaned) {
        let pos = m.end();
        return format!(
            "{}{block}\r\n{}",
            &cleaned[..pos],
            cleaned[pos..].trim_start_matches(['\r', '\n'])
        );
    }
    format!("{block}\r\n{}", cleaned.trim_start_matches(['\r', '\n']))
}

fn strip_managed_block(raw: &str) -> String {
    MANAGED_BLOCK_RE.replace_all(raw, "").into_owned()
}

fn write_utf8_bom(path: &Path, content: &str) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(content.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(content.as_bytes());
    fs::write(path, bytes)
}

fn ensure_unix_executable(path: &Path) {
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

fn escape_pwsh_single(s: &str) -> String {
    crate::phase4_accounts::escape_pwsh_single_safe(s)
}

fn escape_bash_double(s: &str) -> String {
    let clean: String = s
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .collect();
    clean
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`")
}

fn resolve_cli_hint(seat: &AppSeat) -> String {
    match seat.id.to_lowercase().as_str() {
        "claude" => "claude".to_string(),
        "chatgpt" => "codex".to_string(),
        "claude-desktop" => "Claude".to_string(),
        "chatgpt-desktop" => "chatgpt-desktop.exe".to_string(),
        "gemini-desktop" => "Gemini".to_string(),
        "gemini-cli" => "gemini".to_string(),
        "grok-build" => "grok".to_string(),
        "opencode" => "opencode".to_string(),
        "openclaw" => "openclaw".to_string(),
        "hermes" => "hermes".to_string(),
        "pi" => "pi".to_string(),
        "minimax-code" => "minimax".to_string(),
        "kimi-code" => "kimi".to_string(),
        "deepseek-harness" => "deepseek".to_string(),
        "oh-my-pi" => "omp".to_string(),
        "windsurf" => "windsurf".to_string(),
        "kiro" => "kiro".to_string(),
        "vscode-copilot" => "code".to_string(),
        "zed" => "zed".to_string(),
        "trae" => "trae".to_string(),
        "codebuddy" => "codebuddy".to_string(),
        _ => seat
            .launch_command_win
            .as_deref()
            .and_then(|s| s.split_whitespace().next())
            .unwrap_or(&seat.id)
            .to_string(),
    }
}

fn is_gemini_desktop_exe_path(exe_path: Option<&str>) -> bool {
    let Some(raw) = exe_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let norm = raw.replace('/', "\\").to_lowercase();
    norm.contains(r"\google\gemini\")
        || norm.contains(r"\programs\gemini\")
        || norm.contains("gemini.app")
}

fn resolve_running_check_tokens(seat_lower: &str) -> &'static [&'static str] {
    match seat_lower {
        "gemini-desktop" => &[
            "gemini-desktop-app",
            "geminiapplauncher",
            "gemini-desktop-container",
        ],
        "gemini-cli" => &["gemini-cli-proc"],
        _ => resolve_process_names(seat_lower),
    }
}

fn resolve_process_names(seat_lower: &str) -> &'static [&'static str] {
    match seat_lower {
        "claude" => &["claude"],
        "claude-desktop" => &["Claude"],
        "chatgpt-desktop" => &["ChatGPT"],
        "gemini-desktop" => &["Gemini", "GeminiAppLauncher"],
        "cursor" => &["Cursor"],
        "chatgpt" => &["codex"],
        "gemini-cli" => &["gemini"],
        "grok-build" => &["grok"],
        "opencode" => &["opencode"],
        "openclaw" => &["openclaw"],
        "hermes" => &["hermes"],
        "pi" => &["pi"],
        "minimax-code" => &["minimax"],
        "kimi-code" => &["kimi"],
        "deepseek-harness" => &["deepseek"],
        "oh-my-pi" => &["omp"],
        "windsurf" => &["Windsurf"],
        "kiro" => &["Kiro"],
        "vscode-copilot" => &["Code"],
        "zed" => &["Zed", "zed"],
        "trae" => &["Trae"],
        "codebuddy" => &["CodeBuddy", "codebuddy"],
        _ => &[],
    }
}

fn resolve_custom_or_detected(seat: &AppSeat, fallback: impl FnOnce() -> Option<String>) -> Option<String> {
    if let Some(custom) = seat.custom_executable_path.as_deref() {
        let trimmed = custom.trim().trim_matches('"');
        if !trimmed.is_empty() && Path::new(trimmed).exists() {
            return Some(trimmed.to_string());
        }
    }
    fallback()
}

fn apply_proxy_env(
    cmd: &mut Command,
    http_proxy: &str,
    socks_proxy: &str,
    no_proxy: &str,
    exit_timezone: Option<&str>,
) {
    cmd.env("HTTP_PROXY", http_proxy)
        .env("HTTPS_PROXY", http_proxy)
        .env("ALL_PROXY", socks_proxy)
        .env("NO_PROXY", no_proxy);
    if let Some(tz) = exit_timezone.filter(|s| !s.trim().is_empty()) {
        cmd.env("TZ", tz);
    }
}

fn append_split_args(cmd: &mut Command, extra_args: Option<&str>) {
    let Some(raw) = extra_args.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in raw.chars() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                cur.push(c);
            }
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            continue;
        }
        if c.is_whitespace() {
            if !cur.is_empty() {
                cmd.arg(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        cmd.arg(cur);
    }
}

fn resolve_windows_powershell_exe() -> String {
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
    let pf7 = PathBuf::from(&pf)
        .join("PowerShell")
        .join("7")
        .join("pwsh.exe");
    if pf7.is_file() {
        return pf7.to_string_lossy().to_string();
    }
    if let Some(local) = dirs::data_local_dir() {
        let store = local.join("Microsoft").join("WindowsApps").join("pwsh.exe");
        if store.is_file() {
            return store.to_string_lossy().to_string();
        }
    }
    "powershell.exe".to_string()
}

fn start_windows_interactive_shell(init_cmd: &str) -> Result<(), String> {
    let ps_exe = resolve_windows_powershell_exe();
    let wt_alias = dirs::data_local_dir()
        .map(|d| d.join("Microsoft").join("WindowsApps").join("wt.exe"))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().to_string());

    if let Some(ref wt) = wt_alias {
        let (exe, args) = build_windows_interactive_shell_args(init_cmd, &ps_exe, Some(wt));
        if Command::new(&exe).args(&args).spawn().is_ok() {
            return Ok(());
        }
    }
    let (exe, args) = build_windows_interactive_shell_args(init_cmd, &ps_exe, None);
    Command::new(&exe)
        .args(&args)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn default_check_process_running(process_names: &[&str]) -> bool {
    if process_names.is_empty() {
        return false;
    }
    let snapshot: HashSet<String> = {
        let Ok(mut guard) = PROC_SNAPSHOT_CACHE.lock() else {
            return false;
        };
        if guard.0.elapsed() > Duration::from_secs(5) {
            let mut fresh = HashSet::new();
            if let Ok(mut sys) = PROC_SYS_POOL.lock() {
                // 仅轻量枚举进程名，严禁触发 ProcessRefreshKind::everything() 全量 OpenProcess
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::All,
                    true,
                    ProcessRefreshKind::nothing(),
                );
                let mut codex_pids = Vec::new();
                let mut gemini_pids = Vec::new();
                let mut browser_pids = Vec::new();
                for (pid, proc_info) in sys.processes() {
                    let raw_name = proc_info.name().to_string_lossy();
                    let stem = raw_name.strip_suffix(".exe").unwrap_or(&raw_name);
                    if stem.is_empty() {
                        continue;
                    }
                    if stem.eq_ignore_ascii_case("codex") {
                        codex_pids.push(*pid);
                        continue;
                    }
                    if stem.eq_ignore_ascii_case("gemini") {
                        gemini_pids.push(*pid);
                        continue;
                    }
                    if is_chromium_host_stem(stem) {
                        browser_pids.push(*pid);
                    }
                    fresh.insert(stem.to_lowercase());
                }
                if !codex_pids.is_empty() {
                    sys.refresh_processes_specifics(
                        ProcessesToUpdate::Some(&codex_pids),
                        false,
                        ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet),
                    );
                    for pid in codex_pids {
                        if let Some(proc_info) = sys.process(pid) {
                            let exe_path =
                                proc_info.exe().map(|p| p.to_string_lossy().to_string());
                            if !is_bundled_desktop_codex_path(exe_path.as_deref()) {
                                fresh.insert("codex".to_string());
                                break;
                            }
                        }
                    }
                }
                if !gemini_pids.is_empty() {
                    sys.refresh_processes_specifics(
                        ProcessesToUpdate::Some(&gemini_pids),
                        false,
                        ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet),
                    );
                    for pid in gemini_pids {
                        if let Some(proc_info) = sys.process(pid) {
                            let exe_path =
                                proc_info.exe().map(|p| p.to_string_lossy().to_string());
                            if is_gemini_desktop_exe_path(exe_path.as_deref()) {
                                fresh.insert("gemini-desktop-app".to_string());
                            } else {
                                fresh.insert("gemini-cli-proc".to_string());
                            }
                        }
                    }
                }
                if !browser_pids.is_empty() {
                    sys.refresh_processes_specifics(
                        ProcessesToUpdate::Some(&browser_pids),
                        false,
                        ProcessRefreshKind::nothing().with_cmd(UpdateKind::OnlyIfNotSet),
                    );
                    for pid in browser_pids {
                        if let Some(proc_info) = sys.process(pid) {
                            let cmd_vec: Vec<String> = proc_info
                                .cmd()
                                .iter()
                                .map(|s| s.to_string_lossy().to_string())
                                .collect();
                            if is_gemini_chromium_container_cmdline(&cmd_vec) {
                                fresh.insert("gemini-desktop-container".to_string());
                                break;
                            }
                        }
                    }
                }
            }
            guard.0 = Instant::now();
            guard.1 = fresh;
        }
        guard.1.clone()
    };

    process_names
        .iter()
        .any(|name| snapshot.contains(&name.to_lowercase()))
}

/// 收集当前正在运行的原版 Gemini Desktop 客户端 PID 与专属隔离 Chromium 容器顶层主进程 PID
fn collect_gemini_desktop_pids(my_pid: u32) -> (HashSet<u32>, HashSet<u32>) {
    let mut native_pids = HashSet::new();
    let mut container_pids = HashSet::new();
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing(),
    );

    let mut gemini_candidates = Vec::new();
    let mut browser_candidates = Vec::new();
    for (pid, proc_info) in sys.processes() {
        let pid_u32 = pid.as_u32();
        if pid_u32 == my_pid {
            continue;
        }
        let raw_name = proc_info.name().to_string_lossy();
        let stem = raw_name.strip_suffix(".exe").unwrap_or(&raw_name);
        if stem.eq_ignore_ascii_case("gemini") || stem.eq_ignore_ascii_case("geminiapplauncher") {
            gemini_candidates.push(*pid);
        } else if is_chromium_host_stem(stem) {
            browser_candidates.push(*pid);
        }
    }

    if !gemini_candidates.is_empty() {
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&gemini_candidates),
            false,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
        );
        for pid in gemini_candidates {
            if let Some(proc_info) = sys.process(pid) {
                let raw_name = proc_info.name().to_string_lossy();
                let stem = raw_name.strip_suffix(".exe").unwrap_or(&raw_name);
                let exe_str = proc_info
                    .exe()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                let exe_lower = exe_str.to_ascii_lowercase();
                if exe_lower.contains("npm")
                    || exe_lower.contains("nodejs")
                    || exe_lower.contains(".gemini")
                    || exe_lower.contains("bun")
                    || exe_lower.contains("pnpm")
                {
                    continue;
                }
                if stem.eq_ignore_ascii_case("geminiapplauncher")
                    || is_gemini_desktop_exe_path(Some(&exe_str))
                {
                    native_pids.insert(pid.as_u32());
                }
            }
        }
    }

    if !browser_candidates.is_empty() {
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&browser_candidates),
            false,
            ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
        );
        for pid in browser_candidates {
            if let Some(proc_info) = sys.process(pid) {
                let cmd_vec: Vec<String> = proc_info
                    .cmd()
                    .iter()
                    .map(|s| s.to_string_lossy().to_string())
                    .collect();
                if is_gemini_chromium_container_cmdline(&cmd_vec) {
                    container_pids.insert(pid.as_u32());
                }
            }
        }
    }

    (native_pids, container_pids)
}

async fn close_gemini_desktop_processes(my_pid: u32) -> usize {
    let (native_pids, container_pids) = collect_gemini_desktop_pids(my_pid);
    let all_initial: HashSet<u32> = native_pids
        .iter()
        .chain(container_pids.iter())
        .copied()
        .collect();
    if all_initial.is_empty() {
        return 0;
    }

    #[cfg(windows)]
    {
        post_wm_close_for_pids(&all_initial);
    }

    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(220)).await;
        let (rem_n, rem_c) = collect_gemini_desktop_pids(my_pid);
        if rem_n.is_empty() && rem_c.is_empty() {
            return all_initial.len();
        }
    }

    let (rem_n, rem_c) = collect_gemini_desktop_pids(my_pid);
    let remaining: HashSet<u32> = rem_n.into_iter().chain(rem_c).collect();
    if !remaining.is_empty() {
        let mut sys = System::new();
        let pid_objs: Vec<sysinfo::Pid> = remaining
            .iter()
            .map(|&p| sysinfo::Pid::from_u32(p))
            .collect();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pid_objs),
            false,
            ProcessRefreshKind::nothing(),
        );
        for pid in pid_objs {
            if let Some(proc_info) = sys.process(pid) {
                let _ = proc_info.kill();
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    all_initial.len()
}

fn collect_antigravity_pids_and_dirs(my_pid: u32) -> (HashSet<u32>, Vec<String>) {
    let mut pids = HashSet::new();
    let mut dirs_set = HashSet::new();
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    for (pid, proc_info) in sys.processes() {
        let pid_u32 = pid.as_u32();
        if pid_u32 == my_pid {
            continue;
        }
        let raw_name = proc_info.name().to_string_lossy();
        let stem = raw_name.strip_suffix(".exe").unwrap_or(&raw_name);
        if stem.eq_ignore_ascii_case("antigravity") {
            pids.insert(pid_u32);
            if let Some(dir) = proc_info.exe().and_then(|p| p.parent()) {
                let d = dir.to_string_lossy().to_ascii_lowercase();
                if !d.is_empty() {
                    dirs_set.insert(d);
                }
            }
        }
    }
    (pids, dirs_set.into_iter().collect())
}

#[cfg(windows)]
fn collect_matching_pids(target_names: &[&str], seat_lower: &str) -> HashSet<u32> {
    let my_pid = std::process::id();
    let mut pids = HashSet::new();
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    for (pid, proc_info) in sys.processes() {
        let pid_u32 = pid.as_u32();
        if pid_u32 == my_pid {
            continue;
        }
        let raw_name = proc_info.name().to_string_lossy();
        let stem = raw_name.strip_suffix(".exe").unwrap_or(&raw_name);
        if !target_names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(stem))
        {
            continue;
        }
        let exe_lower = proc_info
            .exe()
            .map(|p| p.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if seat_lower == "claude-desktop"
            && (exe_lower.contains("npm")
                || exe_lower.contains("nodejs")
                || exe_lower.contains(".claude")
                || exe_lower.contains("bun")
                || exe_lower.contains("pnpm"))
        {
            continue;
        }
        if seat_lower == "gemini-desktop"
            && (exe_lower.contains("npm")
                || exe_lower.contains("nodejs")
                || exe_lower.contains(".gemini")
                || exe_lower.contains("bun")
                || exe_lower.contains("pnpm"))
        {
            continue;
        }
        if seat_lower == "chatgpt" && is_bundled_desktop_codex_path(Some(&exe_lower)) {
            continue;
        }
        pids.insert(pid_u32);
    }
    pids
}

#[cfg(windows)]
fn focus_top_level_window_for_pids(pids: &HashSet<u32>) -> bool {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GetWindow, GetWindowTextLengthW,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow,
        GW_OWNER, SW_RESTORE,
    };

    struct FocusCtx<'a> {
        pids: &'a HashSet<u32>,
        found: Option<(HWND, u32)>,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam as *mut FocusCtx<'_>) };
        let mut proc_id: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut proc_id);
        }
        if !ctx.pids.contains(&proc_id) {
            return 1;
        }
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        let owner = unsafe { GetWindow(hwnd, GW_OWNER) };
        let title_len = unsafe { GetWindowTextLengthW(hwnd) };
        if visible && owner.is_null() && title_len > 0 {
            ctx.found = Some((hwnd, proc_id));
            return 0;
        }
        1
    }

    let mut ctx = FocusCtx { pids, found: None };
    unsafe {
        EnumWindows(Some(enum_cb), (&mut ctx as *mut FocusCtx<'_>) as LPARAM);
    }
    if let Some((hwnd, pid)) = ctx.found {
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = AllowSetForegroundWindow(pid);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
        true
    } else {
        false
    }
}

#[cfg(windows)]
fn post_wm_close_for_pids(pids: &HashSet<u32>) {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, GW_OWNER,
        WM_CLOSE,
    };

    struct CloseCtx<'a> {
        pids: &'a HashSet<u32>,
    }

    unsafe extern "system" fn enum_close_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &*(lparam as *const CloseCtx<'_>) };
        let mut proc_id: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut proc_id);
        }
        if !ctx.pids.contains(&proc_id) {
            return 1;
        }
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        let owner = unsafe { GetWindow(hwnd, GW_OWNER) };
        if visible && owner.is_null() {
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
        1
    }

    let ctx = CloseCtx { pids };
    unsafe {
        EnumWindows(Some(enum_close_cb), (&ctx as *const CloseCtx<'_>) as LPARAM);
    }
}
