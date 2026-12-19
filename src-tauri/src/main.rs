//! Agent Proxy Hub v2 — Tauri v2 + Rust 跨平台桌面主程序：
//! - 单实例互斥保护（重复启动自动唤起已有主窗口）
//! - 嵌入式 Axum 控制面（127.0.0.1:17880 + 63 条 REST API + `/ws/events`）
//! - 无边框圆角主窗口 + 系统托盘常驻 + 托盘快捷面板 (`/?tray=1`) + 置顶迷你悬浮监控卡 (`/?mini=1`)
//! - 迷你悬浮卡坐标 400ms 防抖持久化 + 多显示器边界钳制

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use aph_core::ProjectMetadata;
use aph_host::{open_url_in_default_browser, start_hub_server, HubHostOptions, RunningHubServer};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::PageLoadEvent;
use tauri::{
    AppHandle, LogicalSize, Manager, PhysicalPosition, Size, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};
use url::Url;

const TRAY_WIDTH: f64 = 376.0;
const TRAY_DEFAULT_HEIGHT: f64 = 520.0;
const MINI_WIDTH: f64 = 328.0;
const MINI_DEFAULT_HEIGHT: f64 = 250.0;

struct DesktopRuntimeState {
    base_url: String,
    server: RunningHubServer,
    really_exiting: AtomicBool,
    last_mini_move: Mutex<Option<(Instant, i32, i32)>>,
    last_tray_shown_at: Mutex<Option<Instant>>,
    last_tray_anchor: Mutex<Option<PhysicalPosition<f64>>>,
    tray_hide_gen: AtomicU64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DesktopBridgePayload {
    #[serde(rename = "type")]
    cmd_type: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    height: Option<f64>,
}

fn post_host_message(win: &WebviewWindow, json_payload: &str) {
    let script = format!("window.postMessage({json_payload}, window.location.origin);");
    let _ = win.eval(&script);
}

fn notify_maximized_state(win: &WebviewWindow) {
    let is_max = win.is_maximized().unwrap_or(false);
    let payload = serde_json::json!({
        "type": "window:maximizedState",
        "maximized": is_max
    })
    .to_string();
    post_host_message(win, &payload);
}

fn show_main_window(app: &AppHandle) {
    if let Some(tray) = app.get_webview_window("tray") {
        let _ = tray.hide();
        post_host_message(&tray, r#"{"type":"tray:hidden"}"#);
    }
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
        notify_maximized_state(&main);
    }
}

fn hide_tray_window(app: &AppHandle) {
    if let Some(tray) = app.get_webview_window("tray") {
        let _ = tray.hide();
        post_host_message(&tray, r#"{"type":"tray:hidden"}"#);
    }
    // 隐藏超过 45 秒未再次唤起时自动销毁托盘 WebView2 窗口，释放约 30 MB 空闲渲染进程内存
    if let Some(rt) = app.try_state::<Arc<DesktopRuntimeState>>() {
        let hide_seq = rt.tray_hide_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let app_handle = app.clone();
        let rt_clone = Arc::clone(&rt);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(45)).await;
            if rt_clone.tray_hide_gen.load(Ordering::SeqCst) == hide_seq {
                if let Some(tray) = app_handle.get_webview_window("tray") {
                    if !tray.is_visible().unwrap_or(false) {
                        let _ = tray.destroy();
                    }
                }
            }
        });
    }
}

fn exit_application(app: &AppHandle) {
    if let Some(rt) = app.try_state::<Arc<DesktopRuntimeState>>() {
        rt.really_exiting.store(true, Ordering::SeqCst);
        rt.server.shutdown();
    }
    app.exit(0);
}

fn parse_verify_port_arg(args: &[String]) -> Option<u16> {
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(rest) = a.strip_prefix("--verify-port=") {
            if let Ok(p) = rest.parse::<u16>() {
                if p >= 1024 {
                    return Some(p);
                }
            }
        } else if a.eq_ignore_ascii_case("--verify-port") && i + 1 < args.len() {
            if let Ok(p) = args[i + 1].parse::<u16>() {
                if p >= 1024 {
                    return Some(p);
                }
            }
        }
        i += 1;
    }
    None
}

fn build_token_init_script(token: &str) -> String {
    let encoded = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    format!("window.__APH_API_TOKEN__ = {encoded};")
}

fn is_allowed_bridge_window(window: &WebviewWindow, base_url: &str) -> bool {
    if !matches!(window.label(), "main" | "tray" | "mini") {
        return false;
    }
    let Ok(current) = window.url() else {
        return false;
    };
    let Ok(expected) = Url::parse(base_url) else {
        return false;
    };
    let same_base = current.scheme() == expected.scheme()
        && current.host_str() == expected.host_str()
        && current.port_or_known_default() == expected.port_or_known_default();
    if same_base {
        return true;
    }
    #[cfg(debug_assertions)]
    {
        if current.scheme() == "http"
            && matches!(current.host_str(), Some("127.0.0.1" | "localhost"))
            && current.port_or_known_default() == Some(5173)
        {
            return true;
        }
    }
    false
}

/// 确保托盘快捷面板窗口已创建（须在异步工作线程调用，避免阻塞 Windows WebView2 UI 线程）
fn ensure_tray_window(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(existing) = app.get_webview_window("tray") {
        return Some(existing);
    }
    let rt = app.try_state::<Arc<DesktopRuntimeState>>()?;
    let url_str = format!(
        "{}/?tray=1&shown=1&v={}",
        rt.base_url.trim_end_matches('/'),
        ProjectMetadata::VERSION
    );
    let url = Url::parse(&url_str).ok()?;
    let init_script = build_token_init_script(rt.server.api_token());
    let win = WebviewWindowBuilder::new(app, "tray", WebviewUrl::External(url))
        .title("Agent Proxy Hub Tray")
        .initialization_script(&init_script)
        .inner_size(TRAY_WIDTH, TRAY_DEFAULT_HEIGHT)
        .decorations(false)
        .shadow(true)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible(false)
        .build()
        .ok()?;

    let app_for_ev = app.clone();
    win.on_window_event(move |ev| {
        if let WindowEvent::Focused(false) = ev {
            // 保护 250ms 内刚弹出时的瞬时焦点切换，防止 Windows 点击托盘图标后立刻被失焦事件秒关
            let within_grace = app_for_ev
                .try_state::<Arc<DesktopRuntimeState>>()
                .and_then(|rt| rt.last_tray_shown_at.lock().ok().and_then(|g| *g))
                .is_some_and(|ts| ts.elapsed() < Duration::from_millis(250));
            if !within_grace {
                hide_tray_window(&app_for_ev);
            }
        }
    });
    Some(win)
}

fn position_tray_near_anchor(tray: &WebviewWindow, anchor: PhysicalPosition<f64>, logical_height: Option<f64>) {
    let scale = tray.scale_factor().unwrap_or(1.0);
    let w = (TRAY_WIDTH * scale).round() as i32;
    let h = match logical_height {
        Some(lh) => (lh * scale).round() as i32,
        None => tray
            .outer_size()
            .map(|s| s.height as i32)
            .unwrap_or((TRAY_DEFAULT_HEIGHT * scale).round() as i32),
    };

    // 优先命中包含点击坐标的显示器（支持多屏不同 DPI），回退主屏
    let target_mon = tray
        .available_monitors()
        .ok()
        .and_then(|mons| {
            let ax = anchor.x as i32;
            let ay = anchor.y as i32;
            mons.into_iter().find(|m| {
                let p = m.position();
                let s = m.size();
                ax >= p.x && ax < p.x + s.width as i32 && ay >= p.y && ay < p.y + s.height as i32
            })
        })
        .or_else(|| tray.primary_monitor().ok().flatten())
        .or_else(|| tray.current_monitor().ok().flatten());

    let mut x = anchor.x as i32 - w / 2;
    let mut y = anchor.y as i32 - h - 12;

    if let Some(mon) = target_mon {
        let wa = mon.work_area();
        let min_x = wa.position.x + 8;
        let max_x = wa.position.x + wa.size.width as i32 - w - 8;
        let min_y = wa.position.y + 8;
        let max_y = wa.position.y + wa.size.height as i32 - h - 8;
        x = x.clamp(min_x, max_x.max(min_x));
        if anchor.y as i32 >= wa.position.y + wa.size.height as i32 {
            // 常规底部任务栏：贴合工作区底边上方 8px
            y = max_y.max(min_y);
        } else if y < min_y {
            y = (anchor.y as i32 + 12).clamp(min_y, max_y.max(min_y));
        } else {
            y = y.clamp(min_y, max_y.max(min_y));
        }
    }
    let _ = tray.set_position(PhysicalPosition::new(x, y));
}

fn toggle_tray_at_cursor(app: &AppHandle, click_pos: Option<PhysicalPosition<f64>>) {
    let Some(tray) = ensure_tray_window(app) else {
        show_main_window(app);
        return;
    };
    if tray.is_visible().unwrap_or(false) {
        hide_tray_window(app);
        return;
    }

    if let Some(pos) = click_pos {
        if let Some(rt) = app.try_state::<Arc<DesktopRuntimeState>>() {
            if let Ok(mut g) = rt.last_tray_anchor.lock() {
                *g = Some(pos);
            }
        }
        position_tray_near_anchor(&tray, pos, None);
    }

    if let Some(rt) = app.try_state::<Arc<DesktopRuntimeState>>() {
        // 取消之前的延迟销毁计时器
        rt.tray_hide_gen.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut g) = rt.last_tray_shown_at.lock() {
            *g = Some(Instant::now());
        }
    }
    let _ = tray.show();
    let _ = tray.set_focus();
    post_host_message(&tray, r#"{"type":"tray:shown"}"#);
}

/// 确保置顶迷你悬浮监控卡窗口已创建（须在异步工作线程调用，避免阻塞 Windows WebView2 UI 线程）
fn ensure_mini_window(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(existing) = app.get_webview_window("mini") {
        return Some(existing);
    }
    let rt = app.try_state::<Arc<DesktopRuntimeState>>()?;
    let url_str = format!(
        "{}/?mini=1&shown=1&v={}",
        rt.base_url.trim_end_matches('/'),
        ProjectMetadata::VERSION
    );
    let url = Url::parse(&url_str).ok()?;
    let init_script = build_token_init_script(rt.server.api_token());
    let win = WebviewWindowBuilder::new(app, "mini", WebviewUrl::External(url))
        .title("Agent Proxy Hub Mini")
        .initialization_script(&init_script)
        .inner_size(MINI_WIDTH, MINI_DEFAULT_HEIGHT)
        .decorations(false)
        .shadow(true)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible(false)
        .build()
        .ok()?;

    // 恢复上次坐标并钳制在可见显示器边界内
    let saved_pos = {
        let d = rt
            .server
            .coordinator
            .doc
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (d.preferences.mini_card_x, d.preferences.mini_card_y)
    };
    if let (Some(sx), Some(sy)) = saved_pos {
        let clamped = clamp_point_to_monitors(&win, sx, sy);
        let _ = win.set_position(PhysicalPosition::new(clamped.0, clamped.1));
    } else if let Ok(Some(mon)) = win.primary_monitor() {
        // 首次打开时停靠在主屏右上角偏下安全区域
        let p = mon.position();
        let s = mon.size();
        let scale = win.scale_factor().unwrap_or(1.0);
        let w_px = (MINI_WIDTH * scale) as i32;
        let x = (p.x + s.width as i32 - w_px - 24).max(p.x + 20);
        let y = p.y + 72;
        let _ = win.set_position(PhysicalPosition::new(x, y));
    }

    // 坐标移动 400ms 防抖持久化
    let rt_move = Arc::clone(&rt);
    win.on_window_event(move |ev| {
        if let WindowEvent::Moved(pos) = ev {
            let now = Instant::now();
            if let Ok(mut g) = rt_move.last_mini_move.lock() {
                *g = Some((now, pos.x, pos.y));
            }
            let rt_save = Arc::clone(&rt_move);
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                let latest = rt_save.last_mini_move.lock().ok().and_then(|g| *g);
                if let Some((ts, x, y)) = latest {
                    if ts == now {
                        let mut d = rt_save
                            .server
                            .coordinator
                            .doc
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        d.preferences.mini_card_x = Some(x);
                        d.preferences.mini_card_y = Some(y);
                        let _ = rt_save.server.coordinator.store.save(&d);
                    }
                }
            });
        }
    });

    Some(win)
}

fn clamp_point_to_monitors(win: &WebviewWindow, x: i32, y: i32) -> (i32, i32) {
    if let Ok(monitors) = win.available_monitors() {
        for m in &monitors {
            let p = m.position();
            let s = m.size();
            if x >= p.x
                && x <= p.x + s.width as i32 - 80
                && y >= p.y
                && y <= p.y + s.height as i32 - 60
            {
                return (x, y);
            }
        }
        if let Some(primary) = monitors.first() {
            let p = primary.position();
            let s = primary.size();
            let cx = (p.x + s.width as i32 - 360).max(p.x + 20);
            let cy = p.y + 80;
            return (cx, cy);
        }
    }
    (x.max(20), y.max(20))
}

fn toggle_mini_card(app: &AppHandle, force_visible: Option<bool>) {
    let existing = app.get_webview_window("mini");
    let target_show = force_visible.unwrap_or_else(|| {
        existing
            .as_ref()
            .and_then(|w| w.is_visible().ok())
            .map(|v| !v)
            .unwrap_or(true)
    });

    // 若目标为隐藏，直接销毁悬浮窗 WebView2 进程释放 ~30 MB 内存；再次开启时异步秒建
    if !target_show {
        if let Some(mini) = existing {
            let _ = mini.hide();
            let _ = mini.destroy();
        }
    } else if let Some(mini) = existing.or_else(|| ensure_mini_window(app)) {
        let _ = mini.show();
        let _ = mini.set_focus();
        post_host_message(&mini, r#"{"type":"mini:shown"}"#);
    }

    if let Some(rt) = app.try_state::<Arc<DesktopRuntimeState>>() {
        let mut d = rt
            .server
            .coordinator
            .doc
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if d.preferences.mini_card_enabled != target_show {
            d.preferences.mini_card_enabled = target_show;
            let _ = rt.server.coordinator.store.save(&d);
            rt.server.coordinator.bump_revision();
        }
    }
}

/// 异步桥接命令：运行于 Tokio 工作线程池，彻底规避 Windows 同步命令内创建 WebView2 死锁
#[tauri::command]
async fn desktop_bridge_command(
    app: AppHandle,
    window: WebviewWindow,
    payload: DesktopBridgePayload,
) -> Result<(), String> {
    let Some(rt) = app.try_state::<Arc<DesktopRuntimeState>>() else {
        return Err("桌面运行时未初始化".to_string());
    };
    if !is_allowed_bridge_window(&window, &rt.base_url) {
        return Err("安全拦截：禁止未授权窗口或非本机控制面来源调用桌面桥接命令".to_string());
    }
    match payload.cmd_type.as_str() {
        "window:drag" | "mini:drag" => {
            let _ = window.start_dragging();
        }
        "window:minimize" => {
            let _ = window.minimize();
        }
        "window:toggleMaximize" => {
            if window.is_maximized().unwrap_or(false) {
                let _ = window.unmaximize();
            } else {
                let _ = window.maximize();
            }
            notify_maximized_state(&window);
        }
        "window:hideToTray" => {
            let close_action = app
                .try_state::<Arc<DesktopRuntimeState>>()
                .map(|rt| {
                    rt.server
                        .coordinator
                        .doc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .preferences
                        .close_action
                        .clone()
                })
                .unwrap_or_else(|| "minimize_to_tray".to_string());
            if close_action == "exit" {
                exit_application(&app);
            } else {
                let _ = window.hide();
            }
        }
        "window:toggleMini" | "tray:toggleMini" => {
            toggle_mini_card(&app, None);
        }
        "window:preferencesSync" => {
            if let Some(rt) = app.try_state::<Arc<DesktopRuntimeState>>() {
                let (mini_on, pref_lang) = {
                    let d = rt
                        .server
                        .coordinator
                        .doc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    (d.preferences.mini_card_enabled, d.preferences.language.clone())
                };
                toggle_mini_card(&app, Some(mini_on));
                if let Some(tray) = app.tray_by_id("main-tray") {
                    let _ = tray.set_tooltip(Some(format_tray_tooltip(&pref_lang)));
                }
            }
        }
        "window:openUrl" => {
            if let Some(u) = payload.url.as_deref() {
                match Url::parse(u.trim()) {
                    Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => {
                        let _ = open_url_in_default_browser(parsed.as_str());
                    }
                    _ => {
                        return Err("安全拦截：仅允许打开 http:// 或 https:// 外部链接".to_string());
                    }
                }
            }
        }
        "window:requestAttention" => {
            if let Some(main) = app.get_webview_window("main") {
                let is_focused = main.is_focused().unwrap_or(false);
                let is_visible = main.is_visible().unwrap_or(false);
                let is_minimized = main.is_minimized().unwrap_or(false);
                if !is_focused || !is_visible || is_minimized {
                    let _ = main
                        .request_user_attention(Some(tauri::UserAttentionType::Informational));
                }
            }
        }
        "tray:openMain" | "mini:openMain" => {
            show_main_window(&app);
        }
        "tray:hide" => {
            hide_tray_window(&app);
        }
        "tray:exitApp" => {
            exit_application(&app);
        }
        "tray:resize" => {
            if let Some(h) = payload.height {
                let clamped = h.clamp(220.0, 680.0);
                let _ = window.set_size(Size::Logical(LogicalSize::new(TRAY_WIDTH, clamped)));
                if let Some(anchor) = app
                    .try_state::<Arc<DesktopRuntimeState>>()
                    .and_then(|rt| rt.last_tray_anchor.lock().ok().and_then(|g| *g))
                {
                    position_tray_near_anchor(&window, anchor, Some(clamped));
                }
            }
        }
        "mini:close" => {
            toggle_mini_card(&app, Some(false));
        }
        "mini:resize" => {
            if let Some(h) = payload.height {
                let clamped = h.clamp(140.0, 520.0);
                let _ = window.set_size(Size::Logical(LogicalSize::new(MINI_WIDTH, clamped)));
            }
        }
        _ => {}
    }
    Ok(())
}

/// 解析操作系统默认 UI 语言（用于偏好为 system 时的桌面原生托盘提示）
fn detect_os_ui_locale() -> &'static str {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        // Win32 LANGID 低 10 位为主语言 ID：0x04=Chinese, 0x19=Russian
        let primary = unsafe { GetUserDefaultUILanguage() } & 0x03ff;
        match primary {
            0x04 => "zh-CN",
            0x19 => "ru",
            _ => "en",
        }
    }
    #[cfg(not(windows))]
    {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(key) {
                let low = val.trim().to_ascii_lowercase();
                if low.starts_with("zh") {
                    return "zh-CN";
                }
                if low.starts_with("ru") {
                    return "ru";
                }
                if low.starts_with("en") {
                    return "en";
                }
            }
        }
        "en"
    }
}

fn format_tray_tooltip(pref_lang: &str) -> String {
    let locale = match aph_core::normalize_language_pref(pref_lang) {
        "zh-CN" => "zh-CN",
        "en" => "en",
        "ru" => "ru",
        _ => detect_os_ui_locale(),
    };
    let subtitle = match locale {
        "zh-CN" => "物理直出独立代理",
        "ru" => "Прямой изолированный прокси",
        _ => "Direct Physical Isolated Proxy",
    };
    format!(
        "{} v{} · {}",
        ProjectMetadata::NAME,
        ProjectMetadata::VERSION,
        subtitle
    )
}

fn build_tauri_context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let verify_port = parse_verify_port_arg(&args);
    let start_minimized = args.iter().any(|a| a.eq_ignore_ascii_case("--minimized"));

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_main_window(app);
        }))
        .invoke_handler(tauri::generate_handler![desktop_bridge_command])
        .setup(move |app| {
            let opts = HubHostOptions {
                verify_port,
                ..HubHostOptions::default()
            };
            let server = tauri::async_runtime::block_on(start_hub_server(opts))
                .map_err(std::io::Error::other)?;
            let base_url = server.base_url();
            let (mini_enabled_at_start, initial_lang_pref) = {
                let d = server
                    .coordinator
                    .doc
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                (
                    d.preferences.mini_card_enabled,
                    d.preferences.language.clone(),
                )
            };

            let runtime = Arc::new(DesktopRuntimeState {
                base_url: base_url.clone(),
                server,
                really_exiting: AtomicBool::new(false),
                last_mini_move: Mutex::new(None),
                last_tray_shown_at: Mutex::new(None),
                last_tray_anchor: Mutex::new(None),
                tray_hide_gen: AtomicU64::new(0),
            });
            app.manage(Arc::clone(&runtime));

            // 创建主无边框窗口并直连本地控制面 URL
            let main_url_str = format!(
                "{}/?v={}",
                base_url.trim_end_matches('/'),
                ProjectMetadata::VERSION
            );
            let main_url = Url::parse(&main_url_str).map_err(std::io::Error::other)?;
            let main_init_script = build_token_init_script(runtime.server.api_token());
            let main_win = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(main_url))
                .title(format!(
                    "{} v{}",
                    ProjectMetadata::NAME,
                    ProjectMetadata::VERSION
                ))
                .initialization_script(&main_init_script)
                .inner_size(1360.0, 850.0)
                .min_inner_size(1020.0, 640.0)
                .decorations(false)
                .shadow(true)
                .resizable(true)
                .center()
                .visible(!start_minimized)
                .on_page_load(|win, payload| {
                    if matches!(payload.event(), PageLoadEvent::Finished) {
                        notify_maximized_state(&win);
                    }
                })
                .build()?;

            let app_close = app.handle().clone();
            let rt_close = Arc::clone(&runtime);
            main_win.on_window_event(move |ev| match ev {
                WindowEvent::CloseRequested { api, .. } => {
                    if rt_close.really_exiting.load(Ordering::SeqCst) {
                        return;
                    }
                    let close_action = rt_close
                        .server
                        .coordinator
                        .doc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .preferences
                        .close_action
                        .clone();
                    if close_action == "exit" {
                        rt_close.really_exiting.store(true, Ordering::SeqCst);
                        rt_close.server.shutdown();
                    } else {
                        api.prevent_close();
                        if let Some(m) = app_close.get_webview_window("main") {
                            let _ = m.hide();
                        }
                    }
                }
                WindowEvent::Resized(_) => {
                    if let Some(m) = app_close.get_webview_window("main") {
                        notify_maximized_state(&m);
                    }
                }
                _ => {}
            });

            // 构建系统托盘图标：左键按偏好响应（快捷面板/拉起主窗/悬浮监控窗），右键固定弹出托盘快捷面板（不再被原生 3 项菜单拦截）
            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .tooltip(format_tray_tooltip(&initial_lang_pref))
                .on_tray_icon_event(|tray, ev| {
                    let app = tray.app_handle();
                    match ev {
                        TrayIconEvent::Click {
                            button: MouseButton::Right,
                            button_state: MouseButtonState::Up,
                            position,
                            ..
                        } => {
                            let app_handle = app.clone();
                            tauri::async_runtime::spawn(async move {
                                toggle_tray_at_cursor(&app_handle, Some(position));
                            });
                        }
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            position,
                            ..
                        } => {
                            let action = app
                                .try_state::<Arc<DesktopRuntimeState>>()
                                .map(|rt| {
                                    rt.server
                                        .coordinator
                                        .doc
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .preferences
                                        .tray_left_click_action
                                        .clone()
                                })
                                .unwrap_or_else(|| "toggle_flyout".to_string());
                            match action.as_str() {
                                "show_main" => show_main_window(app),
                                "toggle_mini" => {
                                    let app_handle = app.clone();
                                    tauri::async_runtime::spawn(async move {
                                        toggle_mini_card(&app_handle, None);
                                    });
                                }
                                _ => {
                                    let app_handle = app.clone();
                                    tauri::async_runtime::spawn(async move {
                                        toggle_tray_at_cursor(&app_handle, Some(position));
                                    });
                                }
                            }
                        }
                        TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        } => {
                            show_main_window(app);
                        }
                        _ => {}
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _tray = tray_builder.build(app)?;

            if mini_enabled_at_start {
                let app_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    toggle_mini_card(&app_handle, Some(true));
                });
            }

            Ok(())
        })
        .run(build_tauri_context())
        .expect("启动 Agent Proxy Hub Tauri 桌面容器失败");
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::ipc::Origin;

    #[test]
    fn remote_loopback_origins_authorize_bridge_and_resize_commands() {
        let mut ctx = build_tauri_context();
        let authority = ctx.runtime_authority_mut();

        let cases = [
            ("main", "http://127.0.0.1:17880/?v=2.0.0-alpha.1"),
            ("main", "http://127.0.0.1:18880/?v=2.0.0-alpha.1"),
            ("mini", "http://127.0.0.1:17880/?mini=1&shown=1&v=2.0.0-alpha.1"),
            ("tray", "http://127.0.0.1:17880/?tray=1&shown=1&v=2.0.0-alpha.1"),
            ("main", "http://localhost:17880/"),
        ];

        for (label, raw_url) in cases {
            let origin = Origin::Remote {
                url: Url::parse(raw_url).unwrap(),
            };
            assert!(
                authority
                    .resolve_access("desktop_bridge_command", label, label, &origin)
                    .is_some(),
                "desktop_bridge_command 必须在 {label} @ {raw_url} 放行"
            );
            assert!(
                authority
                    .resolve_access("plugin:window|start_resize_dragging", label, label, &origin)
                    .is_some(),
                "start_resize_dragging 必须在 {label} @ {raw_url} 放行"
            );
        }

        // 安全防线：外部互联网源严禁调用 desktop_bridge_command
        let evil = Origin::Remote {
            url: Url::parse("https://evil.example.com/").unwrap(),
        };
        assert!(
            authority
                .resolve_access("desktop_bridge_command", "main", "main", &evil)
                .is_none(),
            "非环回外部域名必须被 ACL 拒绝"
        );
    }
}
