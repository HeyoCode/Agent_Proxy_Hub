//! Axum 0.8 本地环回 HTTP + WebSocket 控制面服务（63 条 REST API + `/ws/events`）。

use crate::account_export_api::{api_export_accounts, api_reveal_exported_account_file};
use crate::accounts_api::{
    api_delete_agy_account, api_import_agy_rt, api_import_local_agy_account, api_list_agy_accounts,
    api_oauth_cancel, api_oauth_manual_callback, api_oauth_start, api_oauth_status,
    api_preview_agy_import, api_query_agy_account_secrets, api_refresh_agy_account,
    api_switch_agy_account, api_update_agy_account,
};
use crate::multi_accounts_api::{
    api_add_platform_api_key, api_capture_local_platform_account, api_delete_platform_account,
    api_import_platform_accounts, api_list_platform_accounts, api_list_platforms,
    api_platform_oauth_cancel, api_platform_oauth_manual_callback, api_platform_oauth_start,
    api_platform_oauth_status, api_preview_platform_import, api_query_platform_account_secrets,
    api_refresh_platform_account, api_switch_platform_account, api_update_platform_account,
};
use crate::coordinator::{build_effective_seats, HubCoordinator, HubHostOptions};
use crate::requests::*;
use crate::verify_browser::api_launch_agy_verify_browser;
use aph_core::{
    new_short_hex, utc_now_fixed, HubEventLogger, HubStateDocument, ModelPricingRule,
    ProjectMetadata, ProxyNode, ProxyProtocol, QuotaBudgetSettings, SeatQuotaRule,
    SubscriptionSource, TunnelVerificationResult, UpdateCheckReport, UpgradeProgressSnapshot,
    WebDavSyncService,
};
use aph_net::{
    looks_like_clash_yaml, LoopbackSecurityGuard, NodePurityAnalyzer, ProxyNodeImporter,
};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use chrono::Local;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tower_http::services::ServeDir;
use url::Url;

type ApiResult = (StatusCode, Json<Value>);

fn ok_json<T: serde::Serialize>(v: T) -> ApiResult {
    (
        StatusCode::OK,
        Json(serde_json::to_value(v).unwrap_or_else(|_| json!({}))),
    )
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> ApiResult {
    (status, Json(json!({ "message": msg.into() })))
}

/// 构造包含全部 63 条 API、安全守卫中间件与静态前端服务的 Axum Router
pub fn build_router(coord: Arc<HubCoordinator>, wwwroot: Option<PathBuf>) -> Router {
    let api_router = Router::new()
        // 0. 探活 + WebSocket 实时事件推送
        .route("/api/health", get(api_health))
        .route("/ws/events", get(ws_events))
        // 1. 总览
        .route("/api/overview", get(api_overview))
        // 2. 线路池与订阅管理
        .route("/api/nodes", get(api_get_nodes))
        .route("/api/nodes/{id}/approve-insecure", post(api_approve_insecure))
        .route("/api/nodes/manual", post(api_add_manual_node))
        .route("/api/nodes/fetch-subscription", post(api_fetch_subscription))
        .route("/api/subscriptions", get(api_get_subscriptions).post(api_upsert_subscription))
        .route("/api/subscriptions/{id}/refresh", post(api_refresh_subscription))
        .route("/api/subscriptions/{id}", delete(api_delete_subscription))
        .route("/api/nodes/batch-preview", post(api_batch_preview))
        .route("/api/nodes/batch-import", post(api_batch_import))
        .route("/api/nodes/{id}", delete(api_delete_node))
        .route("/api/nodes/{id}/verify", post(api_verify_node))
        .route("/api/nodes/{id}/purity", post(api_node_purity))
        .route("/api/nodes/purity-all", post(api_purity_all))
        .route("/api/nodes/verify-all", post(api_verify_all))
        // 3. AI 席位管理与接管启动
        .route("/api/seats/{id}", put(api_update_seat))
        .route("/api/seats/{id}/takeover", post(api_seat_takeover))
        .route("/api/seats/{id}/launch", post(api_seat_launch))
        .route("/api/seats/{id}/check-country", post(api_seat_check_country))
        .route("/api/seats/{id}/connections", get(api_seat_connections))
        .route("/api/seats/{id}/verify-tunnel", post(api_seat_verify_tunnel))
        .route("/api/seats/{id}/risk-check", post(api_seat_risk_check))
        .route("/api/seats/toggle-all", post(api_seats_toggle_all))
        .route("/api/seats/reorder", post(api_seats_reorder))
        .route("/api/seats/{id}/restart", post(api_seat_restart))
        .route("/api/seats/{id}/focus", post(api_seat_focus))
        // 3.3 Antigravity 多账号池、OAuth 2.0 授权、按需凭据查询与一键切号
        .route("/api/accounts/antigravity", get(api_list_agy_accounts))
        .route(
            "/api/accounts/antigravity/import-preview",
            post(api_preview_agy_import),
        )
        .route(
            "/api/accounts/antigravity/import-rt",
            post(api_import_agy_rt),
        )
        .route(
            "/api/accounts/antigravity/import-local",
            post(api_import_local_agy_account),
        )
        .route(
            "/api/accounts/antigravity/oauth/start",
            post(api_oauth_start),
        )
        .route(
            "/api/accounts/antigravity/oauth/status",
            get(api_oauth_status),
        )
        .route(
            "/api/accounts/antigravity/oauth/callback-manual",
            post(api_oauth_manual_callback),
        )
        .route(
            "/api/accounts/antigravity/oauth/cancel",
            post(api_oauth_cancel),
        )
        .route(
            "/api/accounts/antigravity/{id}",
            patch(api_update_agy_account).delete(api_delete_agy_account),
        )
        .route(
            "/api/accounts/antigravity/{id}/secrets",
            post(api_query_agy_account_secrets),
        )
        .route(
            "/api/accounts/antigravity/{id}/refresh",
            post(api_refresh_agy_account),
        )
        .route(
            "/api/accounts/antigravity/{id}/switch",
            post(api_switch_agy_account),
        )
        .route(
            "/api/accounts/antigravity/{id}/verify-browser",
            post(api_launch_agy_verify_browser),
        )
        // 3.4 统一多应用账号管理（Phase 1：Codex / ChatGPT + Claude Code + Gemini CLI + Antigravity 兼容）
        .route("/api/accounts/platforms", get(api_list_platforms))
        .route("/api/accounts/export", post(api_export_accounts))
        .route(
            "/api/accounts/export/reveal",
            post(api_reveal_exported_account_file),
        )
        .route("/api/accounts/{platform}", get(api_list_platform_accounts))
        .route(
            "/api/accounts/{platform}/capture-local",
            post(api_capture_local_platform_account),
        )
        .route(
            "/api/accounts/{platform}/add-api-key",
            post(api_add_platform_api_key),
        )
        .route(
            "/api/accounts/{platform}/import-preview",
            post(api_preview_platform_import),
        )
        .route(
            "/api/accounts/{platform}/import",
            post(api_import_platform_accounts),
        )
        .route(
            "/api/accounts/{platform}/oauth/start",
            post(api_platform_oauth_start),
        )
        .route(
            "/api/accounts/{platform}/oauth/status",
            get(api_platform_oauth_status),
        )
        .route(
            "/api/accounts/{platform}/oauth/callback-manual",
            post(api_platform_oauth_manual_callback),
        )
        .route(
            "/api/accounts/{platform}/oauth/cancel",
            post(api_platform_oauth_cancel),
        )
        .route(
            "/api/accounts/{platform}/{id}",
            patch(api_update_platform_account).delete(api_delete_platform_account),
        )
        .route(
            "/api/accounts/{platform}/{id}/secrets",
            post(api_query_platform_account_secrets),
        )
        .route(
            "/api/accounts/{platform}/{id}/refresh",
            post(api_refresh_platform_account),
        )
        .route(
            "/api/accounts/{platform}/{id}/switch",
            post(api_switch_platform_account),
        )
        // 3.5 多开隔离实例
        .route("/api/instances", get(api_get_instances).post(api_create_instance))
        .route("/api/instances/{id}", put(api_update_instance).delete(api_delete_instance))
        .route("/api/instances/{id}/launch", post(api_launch_instance))
        // 4. 物理网卡与防干扰设置
        .route("/api/isolation", get(api_get_isolation).put(api_update_isolation))
        .route("/api/isolation/rescan", post(api_rescan_isolation))
        // 4.5 sing-box Sidecar 引擎
        .route("/api/engine/singbox", get(api_get_singbox))
        .route("/api/engine/singbox/install", post(api_install_singbox))
        .route("/api/engine/singbox/path", put(api_set_singbox_path))
        .route("/api/engine/singbox/stop", post(api_stop_singbox))
        .route("/api/engine/singbox/import", post(api_import_singbox))
        // 4.8 桌面偏好与 WebDAV 加密同步
        .route("/api/preferences", get(api_get_preferences).put(api_update_preferences))
        .route("/api/webdav/test", post(api_webdav_test))
        .route("/api/webdav/push", post(api_webdav_push))
        .route("/api/webdav/pull", post(api_webdav_pull))
        // 5. 统计大盘、配额与模型定价
        .route("/api/stats/dashboard", get(api_stats_dashboard))
        .route(
            "/api/stats/quota-settings",
            get(api_get_quota_settings).put(api_update_quota_settings),
        )
        .route("/api/stats/quota-refresh", post(api_quota_refresh))
        .route(
            "/api/stats/conversations/{conversation_id}/audit",
            get(api_conversation_audit),
        )
        .route("/api/stats/sync", post(api_stats_sync))
        .route("/api/stats/pricing", get(api_get_pricing).put(api_upsert_pricing))
        .route("/api/stats/quota-reset-since/{seat_id}", post(api_quota_reset_since))
        // 6. 日志、更新与仓库打开
        .route("/api/diagnostics/logs", get(api_get_logs).delete(api_clear_logs))
        .route("/api/system/update-check", get(api_update_check))
        .route("/api/system/version-jump", get(api_version_jump))
        .route("/api/system/upgrade-status", get(api_upgrade_status))
        .route("/api/system/upgrade", post(api_start_upgrade))
        .route("/api/system/open-repo", post(api_open_repo))
        // 7. 本地存储维护
        .route("/api/maintenance/stats", get(api_maintenance_stats))
        .route("/api/maintenance/cleanup", post(api_maintenance_cleanup))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&coord),
            api_token_auth_middleware,
        ))
        .with_state(coord);

    let router = if let Some(dir) = wwwroot.filter(|d| d.is_dir()) {
        api_router.fallback_service(ServeDir::new(dir).append_index_html_on_directories(true))
    } else {
        api_router
    };

    router
        .layer(middleware::from_fn(no_cache_html_middleware))
        .layer(middleware::from_fn(loopback_security_middleware))
}

/// 绑定独占 127.0.0.1 端口（Windows 启用 `SO_EXCLUSIVEADDRUSE` 防本地端口抢注）
pub fn bind_exclusive_loopback(port: u16) -> std::io::Result<TcpListener> {
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{setsockopt, SOL_SOCKET, SO_EXCLUSIVEADDRUSE};
        let optval: i32 = 1;
        unsafe {
            setsockopt(
                sock.as_raw_socket() as usize,
                SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                &optval as *const i32 as *const u8,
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
    sock.listen(128)?;
    let std_listener: std::net::TcpListener = sock.into();
    TcpListener::from_std(std_listener)
}

/// 绑定独占 IPv6 `[::1]` 端口（Windows 启用 `SO_EXCLUSIVEADDRUSE` 防本地端口抢注）
pub fn bind_exclusive_loopback_v6(port: u16) -> std::io::Result<TcpListener> {
    let addr = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, port, 0, 0));
    let sock = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    let _ = sock.set_only_v6(true);
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{setsockopt, SOL_SOCKET, SO_EXCLUSIVEADDRUSE};
        let optval: i32 = 1;
        unsafe {
            setsockopt(
                sock.as_raw_socket() as usize,
                SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                &optval as *const i32 as *const u8,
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
    sock.listen(128)?;
    let std_listener: std::net::TcpListener = sock.into();
    TcpListener::from_std(std_listener)
}

/// 已启动的嵌入式/独立控制面句柄
pub struct RunningHubServer {
    pub local_addr: SocketAddr,
    pub coordinator: Arc<HubCoordinator>,
    pub join_handle: tokio::task::JoinHandle<()>,
}

impl RunningHubServer {
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.local_addr.port())
    }

    pub fn api_token(&self) -> &str {
        &self.coordinator.api_token
    }

    pub fn shutdown(&self) {
        self.coordinator.shutdown();
    }
}

/// 解析前端静态资源目录（发布态优先读取同级 `wwwroot` 与 macOS `.app/Contents/Resources/wwwroot`，开发态沿祖先目录查找 `web/dist`）
pub fn resolve_wwwroot(custom: Option<&Path>) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    resolve_wwwroot_with_context(custom, exe.as_deref(), cwd.as_deref())
}

/// 可测试纯路径解析器：按显式指定 -> 可执行文件同级 `wwwroot` -> macOS Bundle `../Resources/wwwroot` -> 工作目录 `wwwroot` -> 开发态 `web/dist` 顺序探测
pub fn resolve_wwwroot_with_context(
    custom: Option<&Path>,
    current_exe: Option<&Path>,
    current_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(p) = custom {
        if p.is_dir() {
            return Some(p.to_path_buf());
        }
    }
    if let Some(dir) = current_exe.and_then(Path::parent) {
        let bundled = dir.join("wwwroot");
        if bundled.is_dir() {
            return Some(bundled);
        }
        // macOS 标准 .app Bundle：可执行文件位于 Contents/MacOS/，静态资源必须放在 Contents/Resources/wwwroot
        if let Some(contents_dir) = dir.parent() {
            let mac_res_wwwroot = contents_dir.join("Resources").join("wwwroot");
            if mac_res_wwwroot.is_dir() {
                return Some(mac_res_wwwroot);
            }
        }
    }
    if let Some(cwd) = current_dir {
        let local = cwd.join("wwwroot");
        if local.is_dir() {
            return Some(local);
        }
    }
    // 开发态：兼容 target/debug、target/release、target/<triple>/release、
    // target/debug/build/<crate>/<hash>/out 以及从子 crate 目录启动的多种布局
    if let Some(dir) = current_exe.and_then(Path::parent) {
        for anc in dir.ancestors().take(8) {
            let candidate = anc.join("web").join("dist");
            if candidate.join("index.html").is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(cwd) = current_dir {
        for anc in cwd.ancestors().take(5) {
            let candidate = anc.join("web").join("dist");
            if candidate.join("index.html").is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// 启动嵌入式或独立 Axum 控制面（同时拉起全部后台守护循环）
pub async fn start_hub_server(opts: HubHostOptions) -> Result<RunningHubServer, String> {
    let coord = HubCoordinator::new(&opts)?;
    let configured_port = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if d.host_api_port > 0 {
            d.host_api_port as u16
        } else {
            17880
        }
    };
    let bind_port = opts
        .override_bind_port
        .or(opts.verify_port)
        .unwrap_or(configured_port);

    let listener = bind_exclusive_loopback(bind_port)
        .map_err(|e| format!("绑定控制面端口 127.0.0.1:{bind_port} 失败: {e}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("读取监听地址失败: {e}"))?;

    let wwwroot = resolve_wwwroot(opts.custom_wwwroot.as_deref());
    let router = build_router(Arc::clone(&coord), wwwroot);
    coord.start_background_tasks();

    let shutdown_ct = coord.shutdown_token.clone();
    let join_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                shutdown_ct.cancelled().await;
            })
            .await;
    });

    Ok(RunningHubServer {
        local_addr,
        coordinator: coord,
        join_handle,
    })
}

// ==================== 中间件 ====================

/// 常量时间字节比对（防止本地会话令牌比对的时序侧信道）
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_ws_query_token(query: Option<&str>) -> Option<String> {
    let q = query?;
    for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
        if k == "token" {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

async fn api_token_auth_middleware(
    State(coord): State<Arc<HubCoordinator>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if path == "/api/health" {
        return next.run(req).await;
    }

    let expected = coord.api_token.as_bytes();
    let header_token = req
        .headers()
        .get("x-aph-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let bearer_token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let ws_query_token = if path == "/ws/events" {
        extract_ws_query_token(req.uri().query())
    } else {
        None
    };

    let authed = header_token
        .map(|t| constant_time_eq(t.as_bytes(), expected))
        .unwrap_or(false)
        || bearer_token
            .map(|t| constant_time_eq(t.as_bytes(), expected))
            .unwrap_or(false)
        || ws_query_token
            .as_deref()
            .map(|t| constant_time_eq(t.as_bytes(), expected))
            .unwrap_or(false);

    if !authed {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "message": "Unauthorized: missing or invalid X-APH-Token" })),
        )
            .into_response();
    }

    next.run(req).await
}

async fn loopback_security_middleware(req: Request, next: Next) -> Response {
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok());
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok());
    let method = req.method().as_str();
    let path = req.uri().path();
    let is_protected = path.starts_with("/api/") || path.starts_with("/ws/");

    if !LoopbackSecurityGuard::is_allowed_request(host, method, origin, is_protected) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "message": "Forbidden: loopback origin/host validation failed" })),
        )
            .into_response();
    }
    next.run(req).await
}

async fn no_cache_html_middleware(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let is_html = path == "/" || path.to_ascii_lowercase().ends_with(".html");
    let mut resp = next.run(req).await;
    if is_html {
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-cache, must-revalidate, max-age=0"),
        );
        resp.headers_mut()
            .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
        resp.headers_mut()
            .insert(header::EXPIRES, HeaderValue::from_static("0"));
    }
    resp
}

// ==================== 0. Health + WebSocket ====================

async fn api_health() -> ApiResult {
    ok_json(json!({ "ok": true, "version": ProjectMetadata::VERSION }))
}

async fn ws_events(
    ws: WebSocketUpgrade,
    State(coord): State<Arc<HubCoordinator>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_connection(socket, coord))
}

async fn handle_ws_connection(socket: WebSocket, coord: Arc<HubCoordinator>) {
    let (mut sender, mut receiver) = socket.split();
    let ct = coord.shutdown_token.clone();
    let close_notify = Arc::new(tokio::sync::Notify::new());
    let close_notify_rx = Arc::clone(&close_notify);

    let recv_task = tokio::spawn(async move {
        while let Some(msg) = receiver.next().await {
            match msg {
                Ok(Message::Close(_)) | Err(_) => {
                    close_notify_rx.notify_one();
                    break;
                }
                _ => {}
            }
        }
        close_notify_rx.notify_one();
    });

    loop {
        if ct.is_cancelled() {
            break;
        }
        let cur_rev = coord.current_revision();
        let coord_clone = Arc::clone(&coord);
        let frame = match tokio::task::spawn_blocking(move || {
            coord_clone.get_or_build_ws_overview_frame(cur_rev)
        })
        .await
        {
            Ok(f) => f,
            Err(_) => break,
        };
        if sender.send(Message::Text(frame.into())).await.is_err() {
            break;
        }
        let last_sent_rev = cur_rev;

        // 1.5s 周期推送；若期间配置变更（revision 跃升）则立即提前唤醒
        let mut closed = false;
        for _ in 0..6 {
            tokio::select! {
                _ = ct.cancelled() => { closed = true; break; }
                _ = close_notify.notified() => { closed = true; break; }
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
            if coord.current_revision() != last_sent_rev {
                break;
            }
        }
        if closed {
            break;
        }
    }

    let _ = sender.send(Message::Close(None)).await;
    recv_task.abort();
}

// ==================== 1. Overview ====================

async fn api_overview(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let c = Arc::clone(&coord);
    let payload = tokio::task::spawn_blocking(move || c.build_overview_payload())
        .await
        .unwrap_or_else(|_| json!({}));
    (StatusCode::OK, Json(payload))
}

// ==================== 2. Nodes & Subscriptions ====================

async fn api_get_nodes(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let redacted: Vec<_> = d.nodes.iter().map(|n| n.to_redacted_copy()).collect();
    ok_json(redacted)
}

async fn api_approve_insecure(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(node) = d.nodes.iter_mut().find(|n| n.id == id) else {
        return err_json(StatusCode::NOT_FOUND, "未找到节点");
    };
    node.insecure_approved = true;
    node.isp_summary = "已人工批准跳过证书校验 · 待验真".to_string();
    let redacted = node.to_redacted_copy();
    let name = node.name.clone();
    let _ = coord.store.save(&d);
    drop(d);
    coord.bump_revision();
    HubEventLogger::default_logger()
        .warn("GUARD", format!("用户已批准节点「{name}」跳过 TLS 证书校验"));
    coord.spawn_auto_verify_and_score(vec![id], "批准证书");
    ok_json(redacted)
}

async fn api_add_manual_node(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<ManualNodeRequest>,
) -> ApiResult {
    if req.host.trim().is_empty() || !(1..=65535).contains(&req.port) {
        return err_json(StatusCode::BAD_REQUEST, "主机地址或端口无效 (1~65535)");
    }
    let clean_host = req.host.trim().trim_matches(|c| c == '[' || c == ']').to_string();
    let display_host = if clean_host.contains(':') {
        format!("[{clean_host}]")
    } else {
        clean_host.clone()
    };
    let name = if req.name.trim().is_empty() {
        format!("{:?}-{display_host}:{}", req.protocol, req.port)
    } else {
        req.name.trim().to_string()
    };
    let group = if req.group.trim().is_empty() {
        "手动添加专线".to_string()
    } else {
        req.group.trim().to_string()
    };
    let is_l2 = matches!(
        req.protocol,
        ProxyProtocol::VLESS
            | ProxyProtocol::HYSTERIA2
            | ProxyProtocol::TUIC
            | ProxyProtocol::WIREGUARD
    );
    let node = ProxyNode {
        id: format!("n_{}", new_short_hex(8)),
        protocol: req.protocol,
        name,
        group,
        host: clean_host,
        port: req.port,
        username: req.username.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        password: req.password.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        method: req
            .method
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty()),
        sni: req.sni.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        allow_insecure: req.allow_insecure,
        extra: req.extra.filter(|m| !m.is_empty()),
        status: "unverified".to_string(),
        exit_ip: "—".to_string(),
        isp_summary: if is_l2 {
            format!("{:?} · sing-box 手动添加", req.protocol)
        } else {
            "手动添加 · 待物理直连验真".to_string()
        },
        ..ProxyNode::default()
    };
    let redacted = node.to_redacted_copy();
    let new_node_id = node.id.clone();

    {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.nodes.insert(0, node);
        let _ = coord.store.save(&d);
        if !coord.is_verify_only {
            let eff = build_effective_seats(&d);
            coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
        }
    }
    coord.bump_revision();
    coord.spawn_auto_verify_and_score(vec![new_node_id], "手动添加");
    ok_json(redacted)
}

async fn api_fetch_subscription(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<SubscriptionFetchRequest>,
) -> ApiResult {
    let Ok(parsed_url) = Url::parse(req.url.trim()) else {
        return err_json(
            StatusCode::BAD_REQUEST,
            "请输入有效的 http:// 或 https:// 订阅链接",
        );
    };
    if parsed_url.scheme() != "http" && parsed_url.scheme() != "https" {
        return err_json(
            StatusCode::BAD_REQUEST,
            "请输入有效的 http:// 或 https:// 订阅链接",
        );
    }
    let group = req
        .default_group
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("订阅导入池")
        .to_string();

    match ProxyNodeImporter::fetch_subscription_with_meta_checked(
        parsed_url.as_str(),
        req.proxy_url.as_deref(),
        coord.allow_loopback_subscription,
    )
    .await
    {
        Ok(fetched) => {
            let mut parsed = {
                let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                ProxyNodeImporter::parse(
                    &fetched.raw_content,
                    ProxyProtocol::SOCKS5,
                    &group,
                    Some(&d.nodes),
                )
            };
            for item in &mut parsed.items {
                if let Some(ref n) = item.node {
                    item.node = Some(n.to_redacted_copy());
                }
            }
            let format = if looks_like_clash_yaml(&fetched.raw_content) {
                "Clash YAML"
            } else {
                "URI / Base64"
            };
            ok_json(json!({
                "rawText": fetched.raw_content,
                "preview": parsed,
                "detectedFormat": format,
                "suggestedTitle": fetched.suggested_name,
                "trafficHint": fetched.header_traffic
            }))
        }
        Err(e) => err_json(
            StatusCode::BAD_REQUEST,
            format!("拉取订阅失败：{e}（若订阅域名被拦截，可在右侧填写本机代理如 http://127.0.0.1:7897）"),
        ),
    }
}

async fn api_get_subscriptions(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let list: Vec<_> = d.subscriptions.iter().map(|s| s.to_public_dto()).collect();
    ok_json(list)
}

async fn api_upsert_subscription(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<SubscriptionUpsertRequest>,
) -> ApiResult {
    let Ok(parsed_url) = Url::parse(req.url.trim()) else {
        return err_json(
            StatusCode::BAD_REQUEST,
            "请输入有效的 http:// 或 https:// 订阅链接",
        );
    };
    if parsed_url.scheme() != "http" && parsed_url.scheme() != "https" {
        return err_json(
            StatusCode::BAD_REQUEST,
            "请输入有效的 http:// 或 https:// 订阅链接",
        );
    }

    let sub_id = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let trimmed_url = req.url.trim().to_string();
        let existing_idx = if let Some(ref id) = req.id.as_deref().filter(|s| !s.trim().is_empty()) {
            d.subscriptions.iter().position(|s| s.id == *id)
        } else {
            d.subscriptions.iter().position(|s| s.url == trimmed_url)
        };

        let idx = if let Some(i) = existing_idx {
            i
        } else {
            d.subscriptions.insert(0, SubscriptionSource::default());
            0
        };
        let sub = &mut d.subscriptions[idx];
        sub.url = trimmed_url;
        if let Some(g) = req.group.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sub.group = g.to_string();
        } else if sub.group.trim().is_empty() {
            sub.group = "订阅导入池".to_string();
        }
        sub.proxy_url = req
            .proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        sub.auto_refresh_hours = if req.auto_refresh_hours > 0 {
            req.auto_refresh_hours.clamp(1, 168)
        } else {
            0
        };
        if let Some(n) = req.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sub.name = n.to_string();
        }
        let id = sub.id.clone();
        let _ = coord.store.save(&d);
        id
    };

    match coord.refresh_subscription_by_id(&sub_id).await {
        Ok((sub, diff)) => {
            if !diff.changed_node_ids.is_empty() {
                coord.spawn_auto_verify_and_score(diff.changed_node_ids.clone(), "订阅托管");
            }
            ok_json(json!({
                "subscription": sub.to_public_dto(),
                "diff": diff
            }))
        }
        Err((sub, msg)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "message": format!("订阅源已保存但首次拉取失败：{msg}"),
                "subscription": sub.map(|s| s.to_public_dto())
            })),
        ),
    }
}

async fn api_refresh_subscription(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let exists = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.subscriptions.iter().any(|s| s.id == id)
    };
    if !exists {
        return err_json(StatusCode::NOT_FOUND, "未找到对应订阅源");
    }
    match coord.refresh_subscription_by_id(&id).await {
        Ok((sub, diff)) => {
            if !diff.changed_node_ids.is_empty() {
                coord.spawn_auto_verify_and_score(diff.changed_node_ids.clone(), "订阅刷新");
            }
            ok_json(json!({
                "subscription": sub.to_public_dto(),
                "diff": diff
            }))
        }
        Err((sub, msg)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "message": format!("刷新订阅失败：{msg}"),
                "subscription": sub.map(|s| s.to_public_dto())
            })),
        ),
    }
}

async fn api_delete_subscription(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<RemoveNodesQuery>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let before = d.subscriptions.len();
    d.subscriptions.retain(|s| s.id != id);
    let removed = before - d.subscriptions.len();
    if removed == 0 {
        return err_json(StatusCode::NOT_FOUND, "未找到对应订阅源");
    }

    let bound_ids = d.get_referenced_node_ids();
    let remove_nodes = q.remove_nodes == Some(true);
    let mut removed_nodes = 0usize;
    let mut removed_info_entries = 0usize;
    let mut kept_bound_nodes = 0usize;

    if remove_nodes {
        d.nodes.retain(|n| {
            let belongs = n.source_subscription_id.as_deref() == Some(id.as_str());
            if !belongs {
                return true;
            }
            if bound_ids.contains(&n.id) {
                if !n.is_info_entry() {
                    kept_bound_nodes += 1;
                }
                return true;
            }
            if n.is_info_entry() {
                removed_info_entries += 1;
            } else {
                removed_nodes += 1;
            }
            false
        });
    }
    for n in &mut d.nodes {
        if n.source_subscription_id.as_deref() == Some(id.as_str()) {
            n.source_subscription_id = None;
        }
    }
    let _ = coord.store.save(&d);
    if !coord.is_verify_only {
        let eff = build_effective_seats(&d);
        coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
    }
    coord.bump_revision();
    let log_msg = if remove_nodes {
        format!(
            "已移除订阅源 {id}，批量删除 {removed_nodes} 条节点（另清理 {removed_info_entries} 条提示项，安全保留 {kept_bound_nodes} 条已绑定节点）"
        )
    } else {
        format!("已移除订阅源 {id}（保留所有已导入节点与已绑定席位快照）")
    };
    HubEventLogger::default_logger().info("SUB", log_msg);
    ok_json(json!({
        "removed": removed,
        "removedNodes": removed_nodes,
        "removedInfoEntries": removed_info_entries,
        "keptBoundNodes": kept_bound_nodes
    }))
}

async fn api_batch_preview(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<BatchPreviewRequest>,
) -> ApiResult {
    let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let mut parsed =
        ProxyNodeImporter::parse(&req.raw_text, req.default_protocol, &req.default_group, Some(&d.nodes));
    for item in &mut parsed.items {
        if let Some(ref n) = item.node {
            item.node = Some(n.to_redacted_copy());
        }
    }
    ok_json(parsed)
}

async fn api_batch_import(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<BatchPreviewRequest>,
) -> ApiResult {
    let (parsed_dup, parsed_err, added, added_ids) = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let parsed = ProxyNodeImporter::parse(
            &req.raw_text,
            req.default_protocol,
            &req.default_group,
            Some(&d.nodes),
        );
        let mut added = Vec::new();
        let mut added_ids = Vec::new();
        for item in &parsed.items {
            if item.valid {
                if let Some(ref n) = item.node {
                    added_ids.push(n.id.clone());
                    d.nodes.push(n.clone());
                    added.push(n.to_redacted_copy());
                }
            }
        }
        if !added.is_empty() {
            let _ = coord.store.save(&d);
            if !coord.is_verify_only {
                let eff = build_effective_seats(&d);
                coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
            }
        }
        (parsed.duplicate_count, parsed.error_count, added, added_ids)
    };
    if !added.is_empty() {
        coord.bump_revision();
        coord.spawn_auto_verify_and_score(added_ids, "批量导入");
    }
    ok_json(json!({
        "addedCount": added.len(),
        "duplicateCount": parsed_dup,
        "errorCount": parsed_err,
        "addedNodes": added
    }))
}

async fn api_delete_node(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let before = d.nodes.len();
    d.nodes.retain(|n| n.id != id);
    let removed = before - d.nodes.len();
    if removed == 0 {
        return err_json(StatusCode::NOT_FOUND, "未找到节点");
    }
    let fallback_first = d.nodes.first().map(|n| n.id.clone());
    for seat in &mut d.seats {
        if seat.bound_node_id.as_deref() == Some(id.as_str()) {
            seat.bound_node_id = fallback_first.clone();
        }
        if seat.relay_node_id.as_deref() == Some(id.as_str()) {
            seat.relay_node_id = None;
        }
        if seat.fallback_node_id.as_deref() == Some(id.as_str()) {
            seat.fallback_node_id = None;
        }
        if seat.dev_split_node_id.as_deref() == Some(id.as_str()) {
            seat.dev_split_node_id = None;
        }
    }
    let inst_fallback = fallback_first.unwrap_or_else(|| "direct-phy".to_string());
    for inst in &mut d.instances {
        if inst.bound_node_id == id {
            inst.bound_node_id = inst_fallback.clone();
        }
        if inst.relay_node_id.as_deref() == Some(id.as_str()) {
            inst.relay_node_id = None;
        }
    }
    for acct in &mut d.accounts {
        if acct.bound_node_id.as_deref() == Some(id.as_str()) {
            acct.bound_node_id = None;
        }
    }
    let _ = coord.store.save(&d);
    coord.bump_revision();
    if !coord.is_verify_only {
        let eff = build_effective_seats(&d);
        coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
    }
    ok_json(json!({ "removed": removed }))
}

async fn api_verify_node(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let (mut target, iso) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.nodes.iter().find(|n| n.id == id).cloned() else {
            return err_json(StatusCode::NOT_FOUND, "未找到节点");
        };
        (n, d.isolation.clone())
    };

    if target.protocol == ProxyProtocol::DIRECT_PHYSICAL {
        target.status = "online".to_string();
        target.latency_ms = Some(1);
        target.exit_ip = coord
            .nic_manager
            .get_locked_adapter()
            .and_then(|a| a.ipv4_address)
            .unwrap_or_else(|| "物理网卡直出".to_string());
        target.isp_summary = "本机物理出口直绑（未经代理节点）".to_string();
        target.ai_reachability = vec!["物理直出通道".to_string()];
        target.last_checked_at = Some(utc_now_fixed());
        {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = d.nodes.iter_mut().find(|x| x.id == id) {
                n.status = target.status.clone();
                n.latency_ms = target.latency_ms;
                n.exit_ip = target.exit_ip.clone();
                n.isp_summary = target.isp_summary.clone();
                n.ai_reachability = target.ai_reachability.clone();
                n.last_checked_at = target.last_checked_at;
            }
            let _ = coord.store.save(&d);
        }
        coord.bump_revision();
        HubEventLogger::default_logger().info(
            "VERIFY",
            format!("节点「{}」直出验真完成：{} (1 ms)", target.name, target.exit_ip),
        );
        return ok_json(target.to_redacted_copy());
    }

    let _ = tokio::time::timeout(
        Duration::from_secs(10),
        coord.health_checker.verify_node(&mut target, &iso),
    )
    .await;

    {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = d.nodes.iter_mut().find(|x| x.id == id) {
            n.status = target.status.clone();
            n.latency_ms = target.latency_ms;
            n.jitter_ms = target.jitter_ms;
            n.loss_rate_pct = target.loss_rate_pct;
            n.recent_latencies_ms = target.recent_latencies_ms.clone();
            n.exit_ip = target.exit_ip.clone();
            n.isp_summary = target.isp_summary.clone();
            n.ai_reachability = target.ai_reachability.clone();
            n.last_checked_at = target.last_checked_at;
        }
        let _ = coord.store.save(&d);
    }
    coord.bump_revision();

    if target.status == "online" {
        HubEventLogger::default_logger().info(
            "VERIFY",
            format!(
                "节点「{}」验真通过：{} ({} ms)",
                target.name,
                target.exit_ip,
                target.latency_ms.unwrap_or(1)
            ),
        );
        if NodePurityAnalyzer::is_valid_public_exit_ip(Some(&target.exit_ip))
            && NodePurityAnalyzer::needs_refresh(&target, false)
            && !coord.is_verify_only
        {
            coord.spawn_background_purity_refresh(vec![id.clone()], "单节点验真");
        }
    } else {
        HubEventLogger::default_logger()
            .warn("VERIFY", format!("节点「{}」验真离线：{}", target.name, target.isp_summary));
    }
    ok_json(target.to_redacted_copy())
}

async fn api_node_purity(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<ForceQuery>,
) -> ApiResult {
    let (mut target, iso, linked_relay) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(n) = d.nodes.iter().find(|n| n.id == id).cloned() else {
            return err_json(StatusCode::NOT_FOUND, "未找到节点");
        };
        let relay = d
            .seats
            .iter()
            .find(|s| s.bound_node_id.as_deref() == Some(id.as_str()) && s.relay_node_id.is_some())
            .and_then(|s| s.relay_node_id.as_deref())
            .and_then(|rid| d.nodes.iter().find(|x| x.id == rid && x.enabled).cloned());
        (n, d.isolation.clone(), relay)
    };
    if target.protocol == ProxyProtocol::DIRECT_PHYSICAL || target.is_info_entry() {
        return ok_json(target.to_redacted_copy());
    }
    if !NodePurityAnalyzer::needs_refresh(&target, q.force == Some(true)) {
        return ok_json(target.to_redacted_copy());
    }

    if !NodePurityAnalyzer::is_valid_public_exit_ip(Some(&target.exit_ip)) {
        let mut got_ip = false;
        if let Ok(probed) = tokio::time::timeout(
            Duration::from_secs(8),
            coord.health_checker.probe_exit_ip_via_node(&target, &iso),
        )
        .await
        {
            if probed.ok && NodePurityAnalyzer::is_valid_public_exit_ip(probed.ip.as_deref()) {
                target.exit_ip = probed.ip.unwrap_or(target.exit_ip);
                target.status = "online".to_string();
                if probed.elapsed_ms > 0 && target.latency_ms.is_none() {
                    target.latency_ms = Some(probed.elapsed_ms);
                }
                got_ip = true;
            }
        }
        if !got_ip {
            if let Some(ref rn) = linked_relay {
                // 需前置中转的家宽落地节点：单跳直连不通时改走前置中转补采出口 IP，绝不误标 offline
                if let Ok(probed) = tokio::time::timeout(
                    Duration::from_secs(12),
                    coord.health_checker.probe_exit_ip_via_chain(rn, &target, &iso),
                )
                .await
                {
                    if probed.ok && NodePurityAnalyzer::is_valid_public_exit_ip(probed.ip.as_deref()) {
                        target.exit_ip = probed.ip.unwrap_or(target.exit_ip);
                        target.status = "online".to_string();
                        got_ip = true;
                    }
                }
            }
        }
        if !got_ip && linked_relay.is_none() {
            let _ = tokio::time::timeout(
                Duration::from_secs(8),
                coord.health_checker.verify_node(&mut target, &iso),
            )
            .await;
        }
    }

    if let Some(report) = NodePurityAnalyzer::analyze_node(&target, &iso).await {
        let log_msg = format!(
            "节点「{}」纯净度体检：{} 分 ({} · {})",
            target.name, report.score, report.grade, report.grade_label
        );
        target.purity = Some(report);
        {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = d.nodes.iter_mut().find(|x| x.id == id) {
                n.exit_ip = target.exit_ip.clone();
                n.status = target.status.clone();
                n.latency_ms = target.latency_ms;
                n.purity = target.purity.clone();
            }
            let _ = coord.store.save(&d);
        }
        coord.bump_revision();
        HubEventLogger::default_logger().info("PURITY", log_msg);
    }
    ok_json(target.to_redacted_copy())
}

async fn api_purity_all(
    State(coord): State<Arc<HubCoordinator>>,
    Query(q): Query<ForceQuery>,
) -> ApiResult {
    let force = q.force == Some(true);
    let (targets, skipped_offline, iso, relay_by_landing) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let mut relay_map: HashMap<String, ProxyNode> = HashMap::new();
        for s in &d.seats {
            if let (Some(bid), Some(rid)) = (s.bound_node_id.as_deref(), s.relay_node_id.as_deref()) {
                if let Some(rn) = d.nodes.iter().find(|n| n.id == rid && n.enabled) {
                    relay_map.entry(bid.to_string()).or_insert_with(|| rn.clone());
                }
            }
        }
        let eligible: Vec<_> = d
            .nodes
            .iter()
            .filter(|n| n.protocol != ProxyProtocol::DIRECT_PHYSICAL && !n.is_info_entry())
            .collect();
        let targets: Vec<_> = eligible
            .iter()
            .filter(|n| {
                (NodePurityAnalyzer::is_valid_public_exit_ip(Some(&n.exit_ip))
                    || n.status.eq_ignore_ascii_case("online")
                    || relay_map.contains_key(&n.id))
                    && NodePurityAnalyzer::needs_refresh(n, force)
            })
            .map(|n| (*n).clone())
            .collect();
        let skipped = eligible
            .iter()
            .filter(|n| {
                !NodePurityAnalyzer::is_valid_public_exit_ip(Some(&n.exit_ip))
                    && !n.status.eq_ignore_ascii_case("online")
                    && !relay_map.contains_key(&n.id)
            })
            .count();
        (targets, skipped, d.isolation.clone(), relay_map)
    };

    let total_candidates = targets.len();
    let analyzed = Arc::new(AtomicI32::new(0));
    let skipped_no_exit_ip = Arc::new(AtomicI32::new(0));
    let gate = Arc::new(Semaphore::new(4));

    let batch_fut = async {
        let mut set = tokio::task::JoinSet::new();
        for mut n in targets {
            let c = Arc::clone(&coord);
            let sem = Arc::clone(&gate);
            let iso_c = iso.clone();
            let an = Arc::clone(&analyzed);
            let sk = Arc::clone(&skipped_no_exit_ip);
            let linked_relay = relay_by_landing.get(&n.id).cloned();
            set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return;
                };
                if !NodePurityAnalyzer::is_valid_public_exit_ip(Some(&n.exit_ip)) {
                    let mut probed_ip = None;
                    if let Ok(probed) = tokio::time::timeout(
                        Duration::from_secs(7),
                        c.health_checker.probe_exit_ip_via_node(&n, &iso_c),
                    )
                    .await
                    {
                        if probed.ok
                            && NodePurityAnalyzer::is_valid_public_exit_ip(probed.ip.as_deref())
                        {
                            probed_ip = probed.ip;
                        }
                    }
                    if probed_ip.is_none() {
                        if let Some(ref rn) = linked_relay {
                            if let Ok(probed) = tokio::time::timeout(
                                Duration::from_secs(11),
                                c.health_checker.probe_exit_ip_via_chain(rn, &n, &iso_c),
                            )
                            .await
                            {
                                if probed.ok
                                    && NodePurityAnalyzer::is_valid_public_exit_ip(
                                        probed.ip.as_deref(),
                                    )
                                {
                                    probed_ip = probed.ip;
                                }
                            }
                        }
                    }
                    match probed_ip {
                        Some(ip) => {
                            n.exit_ip = ip;
                            let mut d = c.doc.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(orig) = d.nodes.iter_mut().find(|x| x.id == n.id) {
                                orig.exit_ip = n.exit_ip.clone();
                            }
                        }
                        None => {
                            sk.fetch_add(1, Ordering::SeqCst);
                            return;
                        }
                    }
                }
                if let Some(report) = NodePurityAnalyzer::analyze_node(&n, &iso_c).await {
                    {
                        let mut d = c.doc.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(orig) = d.nodes.iter_mut().find(|x| x.id == n.id) {
                            orig.purity = Some(report);
                        }
                    }
                    an.fetch_add(1, Ordering::SeqCst);
                    c.bump_revision();
                }
            });
        }
        while set.join_next().await.is_some() {}
    };
    let purity_budget_secs = (((total_candidates as u64) + 3) / 4 * 12 + 25).clamp(65, 180);
    let _ = tokio::time::timeout(Duration::from_secs(purity_budget_secs), batch_fut).await;

    let an_cnt = analyzed.load(Ordering::SeqCst);
    let sk_cnt = skipped_no_exit_ip.load(Ordering::SeqCst);
    let nodes_redacted = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if an_cnt > 0 {
            let _ = coord.store.save(&d);
        }
        d.nodes.iter().map(|n| n.to_redacted_copy()).collect::<Vec<_>>()
    };
    coord.bump_revision();
    HubEventLogger::default_logger().info(
        "PURITY",
        format!(
            "批量线路纯净度体检完成：{an_cnt}/{total_candidates} 条更新，离线跳过 {skipped_offline} 条，未取到公网IP {sk_cnt} 条"
        ),
    );
    ok_json(json!({
        "analyzed": an_cnt,
        "totalCandidates": total_candidates,
        "skippedOffline": skipped_offline,
        "skippedNoExitIp": sk_cnt,
        "nodes": nodes_redacted
    }))
}

async fn api_verify_all(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let (targets, iso, locked_nic_name) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let list: Vec<_> = d
            .nodes
            .iter()
            .filter(|n| n.protocol != ProxyProtocol::DIRECT_PHYSICAL && !n.is_info_entry())
            .cloned()
            .collect();
        (
            list,
            d.isolation.clone(),
            coord.nic_manager.get_locked_adapter().map(|a| a.name),
        )
    };

    coord.manual_verify_running.fetch_add(1, Ordering::SeqCst);
    let l2_targets: Vec<_> = targets
        .iter()
        .filter(|n| n.requires_sidecar_engine() && (!n.allow_insecure || n.insecure_approved))
        .cloned()
        .collect();
    let l2_ids: Vec<String> = l2_targets.iter().map(|n| n.id.clone()).collect();
    if !l2_targets.is_empty() && coord.sidecar.get_status().installed {
        let sidecar = Arc::clone(&coord.sidecar);
        let l2_clone = l2_targets.clone();
        let nic_clone = locked_nic_name.clone();
        let iso_clone = iso.clone();
        let _ = tokio::task::spawn_blocking(move || {
            sidecar.ensure_ephemeral_nodes_ready(&l2_clone, nic_clone.as_deref(), &iso_clone, None)
        })
        .await;
    }

    let verified_map: Arc<std::sync::Mutex<HashMap<String, ProxyNode>>> =
        Arc::new(std::sync::Mutex::new(HashMap::new()));
    let gate = Arc::new(Semaphore::new(8));

    let batch_fut = async {
        let mut set = tokio::task::JoinSet::new();
        for mut n in targets.clone() {
            let coord_c = Arc::clone(&coord);
            let checker = Arc::clone(&coord.health_checker);
            let sem = Arc::clone(&gate);
            let iso_c = iso.clone();
            let map = Arc::clone(&verified_map);
            set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return;
                };
                let res = checker.verify_node(&mut n, &iso_c).await;
                {
                    let mut d = coord_c.doc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(orig) = d.nodes.iter_mut().find(|x| x.id == res.id) {
                        orig.status = res.status.clone();
                        orig.latency_ms = res.latency_ms;
                        orig.jitter_ms = res.jitter_ms;
                        orig.loss_rate_pct = res.loss_rate_pct;
                        orig.recent_latencies_ms = res.recent_latencies_ms.clone();
                        orig.exit_ip = res.exit_ip.clone();
                        orig.isp_summary = res.isp_summary.clone();
                        orig.ai_reachability = res.ai_reachability.clone();
                        orig.last_checked_at = res.last_checked_at;
                    }
                }
                if let Ok(mut g) = map.lock() {
                    g.insert(res.id.clone(), res);
                }
                coord_c.bump_revision();
            });
        }
        while set.join_next().await.is_some() {}
    };
    // 按节点数动态分配总预算（每 8 条并发给足 ~10s + 20s 缓冲，上限 180s），绝不因硬编码 22s 误杀未轮到的节点
    let verify_budget_secs = (((targets.len() as u64) + 7) / 8 * 10 + 20).clamp(35, 180);
    let _timed_out = tokio::time::timeout(Duration::from_secs(verify_budget_secs), batch_fut)
        .await
        .is_err();

    coord.manual_verify_running.fetch_sub(1, Ordering::SeqCst);
    if !l2_ids.is_empty() {
        coord.sidecar.release_ephemeral_nodes(Some(&l2_ids));
    }

    let verified_results = verified_map.lock().map(|g| g.clone()).unwrap_or_default();
    let mut online_count = 0usize;
    let mut purity_refresh_ids = Vec::new();
    let nodes_redacted = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        for target in &targets {
            if let Some(orig) = d.nodes.iter_mut().find(|x| x.id == target.id) {
                if let Some(v) = verified_results.get(&target.id) {
                    orig.status = v.status.clone();
                    orig.latency_ms = v.latency_ms;
                    orig.jitter_ms = v.jitter_ms;
                    orig.loss_rate_pct = v.loss_rate_pct;
                    orig.recent_latencies_ms = v.recent_latencies_ms.clone();
                    orig.exit_ip = v.exit_ip.clone();
                    orig.isp_summary = v.isp_summary.clone();
                    orig.ai_reachability = v.ai_reachability.clone();
                    orig.last_checked_at = v.last_checked_at;
                    if orig.status == "online" {
                        online_count += 1;
                        if NodePurityAnalyzer::is_valid_public_exit_ip(Some(&orig.exit_ip))
                            && NodePurityAnalyzer::needs_refresh(orig, false)
                        {
                            purity_refresh_ids.push(orig.id.clone());
                        }
                    }
                }
            }
        }
        let _ = coord.store.save(&d);
        d.nodes.iter().map(|n| n.to_redacted_copy()).collect::<Vec<_>>()
    };
    coord.bump_revision();
    if !purity_refresh_ids.is_empty() {
        coord.spawn_background_purity_refresh(purity_refresh_ids, "全量验真");
    }
    HubEventLogger::default_logger().info(
        "VERIFY",
        format!(
            "全量线路验真完成：已测 {}/{} 条，在线 {online_count} 条 / 离线 {} 条",
            verified_results.len(),
            targets.len(),
            verified_results.len().saturating_sub(online_count)
        ),
    );
    ok_json(nodes_redacted)
}

// ==================== 3. Seats ====================

async fn api_update_seat(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SeatUpdateRequest>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(seat_idx) = d.seats.iter().position(|s| s.id == id) else {
        return err_json(StatusCode::NOT_FOUND, "未找到席位");
    };

    if let Some(ref b_id) = req.bound_node_id {
        if let Some(cand) = d.nodes.iter().find(|n| &n.id == b_id) {
            if cand.allow_insecure && !cand.insecure_approved {
                return err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "节点「{}」声明跳过 TLS 证书校验且尚未批准，请先在线路池点击「批准风险」后再绑定。",
                        cand.name
                    ),
                );
            }
        }
    }
    if let Some(ref r_id) = req.relay_node_id.as_deref().filter(|s| !s.trim().is_empty()) {
        if let Some(cand) = d.nodes.iter().find(|n| n.id == *r_id) {
            if cand.allow_insecure && !cand.insecure_approved {
                return err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "前置中转「{}」跳过 TLS 证书校验尚未批准，请先批准风险。",
                        cand.name
                    ),
                );
            }
        }
    }
    if let Some(ref f_id) = req.fallback_node_id.as_deref().filter(|s| !s.trim().is_empty()) {
        if let Some(cand) = d.nodes.iter().find(|n| n.id == *f_id) {
            if cand.allow_insecure && !cand.insecure_approved {
                return err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "备用容灾节点「{}」跳过 TLS 证书校验尚未批准，请先批准风险。",
                        cand.name
                    ),
                );
            }
        }
    }
    if let Some(ref ds_id) = req.dev_split_node_id.as_deref().filter(|s| !s.trim().is_empty()) {
        if let Some(cand) = d.nodes.iter().find(|n| n.id == *ds_id) {
            if cand.allow_insecure && !cand.insecure_approved {
                return err_json(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "省流分流节点「{}」跳过 TLS 证书校验尚未批准，请先批准风险。",
                        cand.name
                    ),
                );
            }
        }
    }

    let current_port = d.seats[seat_idx].local_port;
    let port_changed = req
        .local_port
        .is_some_and(|p| (1024..=65535).contains(&p) && p != current_port);
    if port_changed {
        let new_port = req.local_port.unwrap();
        let conflict = d.seats.iter().any(|s| s.id != id && s.local_port == new_port)
            || d.instances.iter().any(|i| i.local_port == new_port)
            || new_port == d.host_api_port
            || new_port == d.isolation.default_mixed_port;
        if conflict {
            return err_json(
                StatusCode::BAD_REQUEST,
                format!("本地端口 :{new_port} 已被其他席位或控制面占用，请更换端口。"),
            );
        }
    }

    let seat_before = d.seats[seat_idx].clone();
    let eff_enabled = req.enabled.unwrap_or(seat_before.enabled);
    let eff_bound_id = req
        .bound_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| seat_before.bound_node_id.clone());
    let mut eff_relay_id = match req.relay_node_id.as_deref() {
        Some(raw) => {
            let t = raw.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        None => seat_before.relay_node_id.clone(),
    };
    let explicit_relay_set = req
        .relay_node_id
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());

    // 若本次显式指定了前置中转，先确认节点存在
    if explicit_relay_set {
        let rid = eff_relay_id.as_deref().unwrap_or("");
        if !d.nodes.iter().any(|n| n.id == rid) {
            return err_json(
                StatusCode::BAD_REQUEST,
                "指定的前置中转节点不存在，请刷新节点列表后重试。",
            );
        }
    }

    let eff_bound_node = eff_bound_id
        .as_deref()
        .and_then(|bid| d.nodes.iter().find(|n| n.id == bid))
        .cloned();
    let mut auto_cleared_relay_reason: Option<String> = None;

    if let Some(ref rid) = eff_relay_id.clone() {
        if let (Some(relay_cand), Some(bound_cand)) = (
            d.nodes.iter().find(|n| n.id == *rid),
            eff_bound_node.as_ref(),
        ) {
            if let Err(compat_err) = ProxyNode::validate_chain_pair(relay_cand, bound_cand) {
                if !explicit_relay_set && req.bound_node_id.is_some() {
                    // 仅切换主线导致与原有前置中转冲突（如切回物理直出/切到中转自身/协议不兼容）：自动解绑旧中转避免 400 卡死切换
                    eff_relay_id = None;
                    auto_cleared_relay_reason = Some(compat_err);
                } else {
                    return err_json(StatusCode::BAD_REQUEST, compat_err);
                }
            }
        }
    }

    // 若启用态下最终拓扑需要 sing-box 扩展内核，先检查内核是否已安装，避免返回假 200
    let needs_sidecar = eff_enabled
        && (eff_bound_node
            .as_ref()
            .is_some_and(|b| b.requires_sidecar_engine())
            || eff_relay_id
                .as_deref()
                .and_then(|rid| d.nodes.iter().find(|n| n.id == rid))
                .is_some_and(|r| r.requires_sidecar_engine()));
    if needs_sidecar && !coord.is_verify_only && !coord.sidecar.get_status().installed {
        return err_json(
            StatusCode::BAD_REQUEST,
            "当前线路组合需要 sing-box 扩展内核（VLESS / Hysteria2 / TUIC / WireGuard 或原生双跳），请先在「网卡隔离」页一键安装后再启用。",
        );
    }

    // 必须在改写 local_port 之前检测当前接管态
    let was_taken_over_before_port_change = port_changed
        && !coord.is_verify_only
        && coord.takeover_service.inspect_seat(&d.seats[seat_idx]).is_taken_over;

    let bound_snapshot_hash = req.bound_node_id.as_ref().and_then(|bid| {
        d.nodes
            .iter()
            .find(|n| &n.id == bid)
            .map(|n| n.config_snapshot_hash())
    });
    let relay_snapshot_hash = eff_relay_id.as_ref().and_then(|rid| {
        d.nodes
            .iter()
            .find(|n| &n.id == rid)
            .map(|n| n.config_snapshot_hash())
    });
    let ack_snapshot_hash = if req.acknowledge_drift == Some(true) {
        d.seats[seat_idx]
            .bound_node_id
            .as_ref()
            .and_then(|bid| d.nodes.iter().find(|n| &n.id == bid))
            .map(|n| n.config_snapshot_hash())
    } else {
        None
    };

    let seat = &mut d.seats[seat_idx];
    if let Some(en) = req.enabled {
        seat.enabled = en;
    }
    if let Some(bid) = req.bound_node_id.clone() {
        seat.bound_node_id = Some(bid.clone());
        seat.bound_node_snapshot_hash = bound_snapshot_hash;
        seat.has_node_drift = false;
        // 切换主线后自动清理与新主线同 ID 的备用/省流冗余指向
        if seat.fallback_node_id.as_deref() == Some(bid.as_str()) {
            seat.fallback_node_id = None;
        }
        if seat.dev_split_node_id.as_deref() == Some(bid.as_str()) {
            seat.dev_split_node_id = None;
        }
    }
    if req.relay_node_id.is_some() || auto_cleared_relay_reason.is_some() {
        seat.relay_node_id = eff_relay_id.clone();
        seat.relay_node_snapshot_hash = relay_snapshot_hash.clone();
    }
    if let Some(fid) = req.fallback_node_id.clone() {
        seat.fallback_node_id = if fid.trim().is_empty() { None } else { Some(fid) };
    }
    if let Some(dsid) = req.dev_split_node_id.clone() {
        seat.dev_split_node_id = if dsid.trim().is_empty() { None } else { Some(dsid) };
    }
    if let Some(p) = req.local_port.filter(|&p| (1024..=65535).contains(&p)) {
        seat.local_port = p;
    }
    if let Some(ks) = req.kill_switch_enabled {
        seat.kill_switch_enabled = ks;
    }
    if let Some(fo) = req.allow_same_group_failover {
        seat.allow_same_group_failover = fo;
    }
    if let Some(cc) = req.expected_country_code {
        let trimmed = cc.trim().to_ascii_uppercase();
        seat.expected_country_code = if trimmed.is_empty() { None } else { Some(trimmed) };
    }
    if let Some(np) = req.custom_no_proxy {
        let t = np.trim();
        seat.custom_no_proxy = if t.is_empty() { None } else { Some(t.to_string()) };
    }
    if let Some(exe) = req.custom_executable_path {
        let t = exe.trim().trim_matches('"');
        seat.custom_executable_path = if t.is_empty() { None } else { Some(t.to_string()) };
    }
    if req.acknowledge_drift == Some(true) {
        seat.bound_node_snapshot_hash = ack_snapshot_hash;
        seat.relay_node_snapshot_hash = relay_snapshot_hash;
        seat.has_node_drift = false;
    }
    if let Some(h) = req.is_hidden {
        seat.is_hidden = h;
    }
    if let Some(p) = req.is_pinned {
        seat.is_pinned = p;
    }
    if let Some(so) = req.sort_order {
        seat.sort_order = so;
    }

    let updated_seat = seat.clone();
    if !coord.is_verify_only {
        let eff = build_effective_seats(&d);
        if let Err(engine_err) = coord
            .proxy_server
            .update_topology_checked(&eff, &d.nodes, &d.isolation)
        {
            // 若常驻 sing-box 配置预校验或启动失败，回滚本次席位状态并把真实错误透传给前端
            d.seats[seat_idx] = seat_before;
            let rollback_eff = build_effective_seats(&d);
            coord
                .proxy_server
                .update_topology(&rollback_eff, &d.nodes, &d.isolation);
            HubEventLogger::default_logger().error("ENGINE", &engine_err);
            return err_json(
                StatusCode::BAD_REQUEST,
                format!("扩展内核同步失败（已保持原配置未变更）：{engine_err}"),
            );
        }
        if was_taken_over_before_port_change {
            let _ = coord.takeover_service.set_takeover(&updated_seat, true);
        }
    }

    coord.takeover_service.invalidate_cache();
    let _ = coord.store.save(&d);
    coord.bump_revision();

    if req.enabled.is_some()
        || req.bound_node_id.is_some()
        || req.fallback_node_id.is_some()
        || req.dev_split_node_id.is_some()
        || req.relay_node_id.is_some()
        || auto_cleared_relay_reason.is_some()
    {
        let bound_name = updated_seat
            .bound_node_id
            .as_deref()
            .and_then(|bid| d.nodes.iter().find(|n| n.id == bid))
            .map(|n| n.name.as_str())
            .unwrap_or("未绑定");
        let relay_name = updated_seat
            .relay_node_id
            .as_deref()
            .and_then(|rid| d.nodes.iter().find(|n| n.id == rid))
            .map(|n| n.name.as_str());
        let route_desc = match relay_name {
            Some(rn) => format!("{rn} → {bound_name}"),
            None => bound_name.to_string(),
        };
        let extra_note = auto_cleared_relay_reason
            .as_deref()
            .map(|r| format!("（已自动解绑冲突前置中转：{r}）"))
            .unwrap_or_default();
        HubEventLogger::default_logger().info(
            "PROXY",
            format!(
                "更新席位「{}」(:{})：状态={} · 链路={route_desc}{extra_note}",
                updated_seat.name,
                updated_seat.local_port,
                if updated_seat.enabled { "启用" } else { "暂停" }
            ),
        );
    }

    ok_json(updated_seat)
}

async fn api_seat_takeover(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SeatTakeoverRequest>,
) -> ApiResult {
    if coord.is_verify_only {
        let seats = coord.doc.lock().unwrap_or_else(|e| e.into_inner()).seats.clone();
        return ok_json(json!({
            "ok": false,
            "message": "验证预览模式禁止修改本机应用配置文件",
            "seatTakeovers": coord.takeover_service.inspect_all(&seats)
        }));
    }

    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = d.seats.iter().position(|s| s.id == id) else {
        return err_json(StatusCode::NOT_FOUND, "未找到席位");
    };
    if req.enabled && !d.seats[idx].enabled {
        d.seats[idx].enabled = true;
        let _ = coord.store.save(&d);
        let eff = build_effective_seats(&d);
        coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
    }
    let seat = d.seats[idx].clone();
    let seats_all = d.seats.clone();
    drop(d);

    let (ok, message, status) = coord.takeover_service.set_takeover(&seat, req.enabled);
    coord.bump_revision();
    HubEventLogger::default_logger().info(
        "PROXY",
        format!(
            "席位「{}」{} -> {message}",
            seat.name,
            if req.enabled { "接管" } else { "还原" }
        ),
    );
    ok_json(json!({
        "ok": ok,
        "message": message,
        "seat": seat,
        "status": status,
        "seatTakeovers": coord.takeover_service.inspect_all(&seats_all)
    }))
}

async fn api_seat_launch(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    if coord.is_verify_only {
        let seats = coord.doc.lock().unwrap_or_else(|e| e.into_inner()).seats.clone();
        return ok_json(json!({
            "ok": false,
            "message": "验证预览模式不拉起外部应用进程",
            "seatTakeovers": coord.takeover_service.inspect_all(&seats)
        }));
    }

    let (seat, bound_node, relay_node, iso, seats_all) = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(idx) = d.seats.iter().position(|s| s.id == id) else {
            return err_json(StatusCode::NOT_FOUND, "未找到席位");
        };
        if !d.seats[idx].enabled {
            d.seats[idx].enabled = true;
            let _ = coord.store.save(&d);
            let eff = build_effective_seats(&d);
            coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
        }
        let s = d.seats[idx].clone();
        let bn = s
            .bound_node_id
            .as_deref()
            .and_then(|bid| d.nodes.iter().find(|n| n.id == bid).cloned());
        let rn = s.relay_node_id.as_deref().and_then(|rid| {
            d.nodes
                .iter()
                .find(|n| n.id == rid && n.enabled)
                .cloned()
        });
        (s, bn, rn, d.isolation.clone(), d.seats.clone())
    };

    if seat
        .expected_country_code
        .as_deref()
        .is_some_and(|c| !c.trim().is_empty())
    {
        let check = coord
            .health_checker
            .check_seat_country_guard(&seat, bound_node.as_ref(), &iso, relay_node.as_ref())
            .await;
        if !check.passed {
            return ok_json(json!({
                "ok": false,
                "blockedByCountryGuard": true,
                "countryCheck": check,
                "message": check.reason,
                "seatTakeovers": coord.takeover_service.inspect_all(&seats_all)
            }));
        }
    }

    let exit_tz = if iso.align_exit_timezone_on_launch {
        bound_node
            .as_ref()
            .and_then(|n| n.purity.as_ref())
            .and_then(|p| p.exit_timezone.as_deref())
    } else {
        None
    };
    let cli_env = coord.resolve_active_cli_profile_env(&seat.id);
    let (ok, message) = coord.takeover_service.launch_with_proxy_and_env(
        &seat,
        None,
        None,
        None,
        iso.inject_web_rtc_guard,
        exit_tz,
        cli_env.as_ref().map(|(m, _)| m),
        cli_env.as_ref().map(|(_, b)| b.as_str()),
    );
    HubEventLogger::default_logger()
        .info("PROXY", format!("受控启动 {} (:{}) -> {message}", seat.name, seat.local_port));
    ok_json(json!({
        "ok": ok,
        "message": message,
        "seatTakeovers": coord.takeover_service.inspect_all(&seats_all)
    }))
}

async fn api_seat_check_country(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let (seat, bound_node, relay_node, iso) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = d.seats.iter().find(|s| s.id == id).cloned() else {
            return err_json(StatusCode::NOT_FOUND, "未找到席位");
        };
        let bn = s
            .bound_node_id
            .as_deref()
            .and_then(|bid| d.nodes.iter().find(|n| n.id == bid).cloned());
        let rn = s.relay_node_id.as_deref().and_then(|rid| {
            d.nodes
                .iter()
                .find(|n| n.id == rid && n.enabled)
                .cloned()
        });
        (s, bn, rn, d.isolation.clone())
    };
    let res = coord
        .health_checker
        .check_seat_country_guard(&seat, bound_node.as_ref(), &iso, relay_node.as_ref())
        .await;
    let history = coord.health_checker.get_country_check_history(&id);
    ok_json(json!({ "check": res, "history": history }))
}

async fn api_seat_connections(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<LimitQuery>,
) -> ApiResult {
    let items = coord
        .proxy_server
        .get_recent_connections(Some(&id), q.limit.unwrap_or(20));
    let country_history = coord.health_checker.get_country_check_history(&id);
    ok_json(json!({ "connections": items, "countryHistory": country_history }))
}

async fn api_seat_verify_tunnel(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let (seat, mut bound_node, relay_node, iso) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = d.seats.iter().find(|s| s.id == id).cloned() else {
            return err_json(StatusCode::NOT_FOUND, "未找到席位");
        };
        let bn = s
            .bound_node_id
            .as_deref()
            .and_then(|bid| d.nodes.iter().find(|n| n.id == bid).cloned());
        let rn = s.relay_node_id.as_deref().and_then(|rid| {
            d.nodes
                .iter()
                .find(|n| n.id == rid && n.enabled)
                .cloned()
        });
        (s, bn, rn, d.isolation.clone())
    };

    if coord.is_verify_only || !seat.enabled {
        let used_chain = if let Some(ref mut bn) = bound_node {
            if bn.protocol == ProxyProtocol::DIRECT_PHYSICAL {
                bn.status = "online".to_string();
                bn.latency_ms = Some(1);
                bn.exit_ip = coord
                    .nic_manager
                    .get_locked_adapter()
                    .and_then(|a| a.ipv4_address)
                    .unwrap_or_else(|| "物理网卡直出".to_string());
                bn.last_checked_at = Some(utc_now_fixed());
                false
            } else if let Some(ref rn) = relay_node {
                let _ = tokio::time::timeout(
                    Duration::from_secs(14),
                    coord.health_checker.verify_node_via_chain(rn, bn, &iso),
                )
                .await;
                true
            } else {
                let _ = tokio::time::timeout(
                    Duration::from_secs(8),
                    coord.health_checker.verify_node(bn, &iso),
                )
                .await;
                false
            }
        } else {
            false
        };
        if let Some(ref bn) = bound_node {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(orig) = d.nodes.iter_mut().find(|n| n.id == bn.id) {
                orig.status = bn.status.clone();
                orig.latency_ms = bn.latency_ms;
                orig.exit_ip = bn.exit_ip.clone();
                orig.isp_summary = bn.isp_summary.clone();
                orig.ai_reachability = bn.ai_reachability.clone();
                orig.last_checked_at = bn.last_checked_at;
            }
            let _ = coord.store.save(&d);
        }
        coord.bump_revision();
        let mode_tag = if coord.is_verify_only {
            "预览模式"
        } else {
            "席位未启用"
        };
        let exit_ip = bound_node
            .as_ref()
            .map(|b| b.exit_ip.clone())
            .unwrap_or_else(|| "—".to_string());
        let hop_tag = if used_chain { "双跳链式" } else { "直连" };
        HubEventLogger::default_logger().info(
            "VERIFY",
            format!("席位「{}」({mode_tag}) {hop_tag}验真完成：{exit_ip}", seat.name),
        );
        return ok_json(TunnelVerificationResult {
            ok: bound_node.as_ref().is_some_and(|b| b.status == "online"),
            seat_id: seat.id,
            local_port: seat.local_port,
            exit_ip,
            latency_ms: bound_node.as_ref().and_then(|b| b.latency_ms),
            node: bound_node.as_ref().map(|b| b.to_redacted_copy()),
            message: format!("{mode_tag}已完成绑定线路{hop_tag}验真（未修改席位启停状态）"),
            ..TunnelVerificationResult::default()
        });
    }

    let timeout_secs = if relay_node.is_some() { 17 } else { 9 };
    let mut res = tokio::time::timeout(
        Duration::from_secs(timeout_secs),
        coord.health_checker.verify_via_local_seat(
            &seat.id,
            seat.local_port,
            bound_node,
            &iso,
            None,
            relay_node.as_ref(),
        ),
    )
    .await
    .unwrap_or_else(|_| TunnelVerificationResult {
        ok: false,
        seat_id: seat.id.clone(),
        local_port: seat.local_port,
        exit_ip: "—".to_string(),
        message: "实流验真超时".to_string(),
        ..TunnelVerificationResult::default()
    });

    if let Some(snap) = coord
        .proxy_server
        .get_traffic_snapshots()
        .into_iter()
        .find(|s| s.seat_id == seat.id)
    {
        res.bytes_tx = snap.bytes_tx;
        res.bytes_rx = snap.bytes_rx;
    }

    if let Some(ref updated_node) = res.node {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(orig) = d.nodes.iter_mut().find(|n| n.id == updated_node.id) {
            orig.status = updated_node.status.clone();
            orig.latency_ms = updated_node.latency_ms;
            orig.jitter_ms = updated_node.jitter_ms;
            orig.loss_rate_pct = updated_node.loss_rate_pct;
            orig.recent_latencies_ms = updated_node.recent_latencies_ms.clone();
            orig.exit_ip = updated_node.exit_ip.clone();
            orig.isp_summary = updated_node.isp_summary.clone();
            orig.ai_reachability = updated_node.ai_reachability.clone();
            orig.last_checked_at = updated_node.last_checked_at;
        }
        let _ = coord.store.save(&d);
    }
    coord.bump_revision();
    if res.ok {
        HubEventLogger::default_logger()
            .info("VERIFY", format!("{} :{} {}", seat.name, seat.local_port, res.message));
    } else {
        HubEventLogger::default_logger()
            .warn("VERIFY", format!("{} :{} {}", seat.name, seat.local_port, res.message));
    }
    ok_json(res)
}

/// 席位级「一键 5 维防泄露风控体检」（IP 资产与黑名单 / AI 端点与 CF 盾 / DNS 泄露 / 时区与 WebRTC 环境 / 并发与同 IP 撞车）
async fn api_seat_risk_check(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let (seat, mut bound_node, all_seats, all_instances, all_nodes, iso) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = d.seats.iter().find(|s| s.id == id).cloned() else {
            return err_json(StatusCode::NOT_FOUND, "未找到席位");
        };
        let bn = s
            .bound_node_id
            .as_deref()
            .and_then(|bid| d.nodes.iter().find(|n| n.id == bid).cloned());
        (
            s,
            bn,
            d.seats.clone(),
            d.instances.clone(),
            d.nodes.clone(),
            d.isolation.clone(),
        )
    };

    // 1. 实测经该席位独立代理端口的出口 Trace、AI 端点 CF 盾及递归 DNS 出口（双跳自动放宽超时预算）
    let has_relay = seat
        .relay_node_id
        .as_deref()
        .map(str::trim)
        .is_some_and(|rid| !rid.is_empty() && Some(rid) != seat.bound_node_id.as_deref());
    let probe = if seat.enabled && !coord.is_verify_only && seat.local_port > 0 {
        let actual_port = coord
            .proxy_server
            .get_bound_port(&seat.id)
            .unwrap_or(seat.local_port);
        aph_net::NodeHealthChecker::probe_seat_dns_and_ai_audit(actual_port as u16, has_relay).await
    } else {
        aph_net::SeatAuditProbeReport::default()
    };

    // 2. 结合最新实测 IP 刷新或读取五维纯净度（含 Spamhaus DNSBL / PTR / ASN / IPQS）
    if let Some(ref mut bn) = bound_node {
        if let Some(ref live_ip) = probe.exit_ip {
            if !live_ip.is_empty() && bn.exit_ip != *live_ip {
                bn.exit_ip = live_ip.clone();
            }
        }
        if !probe.ai_checks.is_empty() {
            bn.ai_reachability = probe.ai_checks.clone();
        }
        if bn.protocol != ProxyProtocol::DIRECT_PHYSICAL
            && aph_net::NodePurityAnalyzer::is_valid_public_exit_ip(Some(&bn.exit_ip))
        {
            if let Some(rep) = aph_net::NodePurityAnalyzer::analyze_node(bn, &iso).await {
                bn.purity = Some(rep.clone());
                let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(orig) = d.nodes.iter_mut().find(|n| n.id == bn.id) {
                    orig.exit_ip = bn.exit_ip.clone();
                    orig.purity = Some(rep);
                }
                let _ = coord.store.save(&d);
            }
        }
    }

    let mut checks: Vec<Value> = Vec::new();
    let mut overall: &'static str = "ok";
    let escalate = |cur: &mut &'static str, next: &'static str| {
        if next == "critical" || (*cur == "ok" && next == "warn") {
            *cur = next;
        }
    };

    // 维度 1：IP 资产层级、FraudScore 与 Spamhaus 黑名单
    let (d1_status, d1_summary, d1_detail, d1_advice) = match bound_node.as_ref() {
        None => (
            "critical",
            "未绑定出口线路".to_string(),
            "当前席位没有绑定任何出口代理节点".to_string(),
            "请先在右侧为该席位绑定纯净原生住宅节点。".to_string(),
        ),
        Some(bn) if bn.protocol == ProxyProtocol::DIRECT_PHYSICAL => (
            "warn",
            format!("物理网卡直出 ({})", bn.exit_ip),
            "直连本地宽带，不经过海外住宅落地节点".to_string(),
            "如需访问 OpenAI / Anthropic，请改绑海外原生 ISP 节点。".to_string(),
        ),
        Some(bn) => match bn.purity.as_ref() {
            Some(p) => {
                let st = if p.score >= 75 && !p.is_tor {
                    "ok"
                } else if p.score >= 45 && !p.is_tor {
                    "warn"
                } else {
                    "critical"
                };
                let flags = if p.risk_flags.is_empty() {
                    "无高危信誉标记".to_string()
                } else {
                    p.risk_flags.join(" · ")
                };
                let detail = format!(
                    "出口 {} · {} ({}) · {} · {} 分 ({}级) · {}",
                    bn.exit_ip,
                    p.asn.as_deref().unwrap_or("—"),
                    p.asn_type,
                    p.asn_org.as_deref().unwrap_or("未知运营商"),
                    p.score,
                    p.grade,
                    flags
                );
                let advice = p
                    .recommendations
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "出口资产与信誉良好，建议保持固定 IP 不频繁切换。".to_string());
                (st, format!("{} 分 ({} · {})", p.score, p.grade, p.grade_label), detail, advice)
            }
            None => (
                "warn",
                format!("出口 {} · 尚未完成纯净度体检", bn.exit_ip),
                "未获取到完整公网出口 IP 或多源情报".to_string(),
                "请先点击「全链路验真」获取公网出口 IP 后再重跑风控体检。".to_string(),
            ),
        },
    };
    escalate(&mut overall, d1_status);
    checks.push(json!({
        "key": "ip_purity",
        "title": "1. IP 资产与 FraudScore / 黑名单",
        "status": d1_status,
        "summary": d1_summary,
        "detail": d1_detail,
        "advice": d1_advice,
    }));

    // 维度 2：AI 平台端点实测与 Cloudflare 拦截盾
    let (d2_status, d2_summary, d2_detail, d2_advice) = if !seat.enabled {
        (
            "warn",
            "席位未启用，跳过实流探测".to_string(),
            "请先开启该席位开关以验证真实代理隧道".to_string(),
            "开启席位后重跑体检，可实时核验 ChatGPT / Claude CF 盾状态。".to_string(),
        )
    } else if probe.cf_challenged {
        (
            "critical",
            "命中 Cloudflare 403 / 1020 质询盾".to_string(),
            format!(
                "实测：{} · 边缘节点 {}",
                probe.ai_checks.join(" / "),
                probe.exit_colo.as_deref().unwrap_or("未知")
            ),
            "当前落地 IP 已被 Cloudflare 风控标记，请更换原生双 ISP 住宅节点。".to_string(),
        )
    } else if probe.ai_checks.iter().any(|c| c.contains("ms")) {
        let jitter_part = bound_node
            .as_ref()
            .and_then(|b| b.jitter_ms)
            .map(|j| format!(" · 抖动 ±{j}ms"))
            .unwrap_or_default();
        let loss_part = bound_node
            .as_ref()
            .and_then(|b| b.loss_rate_pct)
            .filter(|&l| l > 0.0)
            .map(|l| format!(" · 丢包 {l:.0}%"))
            .unwrap_or_default();
        (
            "ok",
            "三大 AI 端点无拦截盾直通".to_string(),
            format!(
                "{} · CF 边缘 {}{}{}",
                probe.ai_checks.join(" / "),
                probe.exit_colo.as_deref().unwrap_or("—"),
                jitter_part,
                loss_part
            ),
            "建议保持端到端 TLS 透传，自动化脚本请优先使用真实浏览器或 curl_cffi。".to_string(),
        )
    } else {
        (
            "critical",
            "代理实流探测失败或超时".to_string(),
            format!("实测结果：{}", if probe.ai_checks.is_empty() { "无响应".to_string() } else { probe.ai_checks.join(" / ") }),
            "请检查主节点在线状态、物理网卡锁与前置中转连通性。".to_string(),
        )
    };
    escalate(&mut overall, d2_status);
    checks.push(json!({
        "key": "ai_cf_probe",
        "title": "2. AI 端点实测与 CF 拦截盾",
        "status": d2_status,
        "summary": d2_summary,
        "detail": d2_detail,
        "advice": d2_advice,
    }));

    // 维度 3：DNS 远端解析路径防泄露
    let (d3_status, d3_summary, d3_detail, d3_advice) = if !seat.enabled {
        (
            "warn",
            "席位未启用".to_string(),
            "无法经独立端口探测递归 DNS 出口".to_string(),
            "开启席位后将自动通过代理隧道实测递归 DNS 归属。".to_string(),
        )
    } else if probe.dns_leak_suspected {
        (
            "critical",
            "疑似存在本地 ISP DNS 泄露".to_string(),
            format!(
                "出口地区 {}，但递归 DNS 落于 {} ({})",
                probe.exit_loc.as_deref().unwrap_or("海外"),
                probe.dns_resolver_geo.as_deref().unwrap_or("未知"),
                probe.dns_resolver_ip.as_deref().unwrap_or("—")
            ),
            "请确认上游代理支持远程域名解析（SOCKS5h / HTTP CONNECT / sing-box DoH），避免本地直连解析 AI 域名。".to_string(),
        )
    } else if let Some(ref dns_ip) = probe.dns_resolver_ip {
        (
            "ok",
            "递归 DNS 与出口路径一致（无泄露）".to_string(),
            format!(
                "远端递归 DNS: {dns_ip} ({}) · 代理出口地区: {}",
                probe.dns_resolver_geo.as_deref().unwrap_or("海外"),
                probe.exit_loc.as_deref().unwrap_or("—")
            ),
            "域名解析已安全走代理出口，未暴露本地运营商位置。".to_string(),
        )
    } else {
        (
            "ok",
            "已启用代理远端解析与防污染 DoH".to_string(),
            "第三方 EDNS 探测源本次未响应，当前本地代理与 sing-box Sidecar 均默认采用加密 DoH 与远端域名转发。".to_string(),
            "如使用自建节点，确保服务端 DNS 出口与落地 IP 位于同一区域。".to_string(),
        )
    };
    escalate(&mut overall, d3_status);
    checks.push(json!({
        "key": "dns_leak",
        "title": "3. DNS 解析路径防泄露",
        "status": d3_status,
        "summary": d3_summary,
        "detail": d3_detail,
        "advice": d3_advice,
    }));

    // 维度 4：本地环境一致性（时区偏差 / Windows TZ 边界 / WebRTC 防护 / 省流分流）
    let local_offset_hours = chrono::Local::now().offset().local_minus_utc() as f64 / 3600.0;
    let exit_tz = bound_node
        .as_ref()
        .and_then(|b| b.purity.as_ref())
        .and_then(|p| p.exit_timezone.clone());
    let tz_hint = exit_tz
        .as_deref()
        .and_then(|tz| aph_net::compute_timezone_mismatch_hint(local_offset_hours, tz));
    let takeover_status = coord.takeover_service.inspect_seat(&seat);
    let has_split = seat
        .dev_split_node_id
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());

    let (d4_status, d4_summary, d4_detail, d4_advice) = if let Some(ref hint) = tz_hint {
        let win_note = if cfg!(windows) {
            "注意：Windows 桌面端 Chromium/Electron 会忽略 TZ 环境变量而读取系统时区"
        } else {
            "通过本工具启动将自动注入 TZ 与 WebRTC 防护参数"
        };
        (
            "warn",
            hint.clone(),
            format!(
                "接管状态: {} · 省流分流: {} · {win_note}",
                if takeover_status.is_taken_over { "已接管" } else { "未接管" },
                if has_split { "已开启" } else { "未开启" }
            ),
            "对风控极严的主力账号，建议优先绑定日本/新加坡/台湾等近时区原生家宽，或将系统时区与出口对齐。".to_string(),
        )
    } else {
        (
            "ok",
            "时区地理高度一致 · WebRTC 隔离就绪".to_string(),
            format!(
                "出口时区: {} · 接管状态: {} · 省流分流: {}",
                exit_tz.as_deref().unwrap_or("与本机一致/未漂移"),
                if takeover_status.is_taken_over { "已接管" } else { "未接管" },
                if has_split { "已开启（AI 死锁主线路，开发下载分流）" } else { "未开启" }
            ),
            "请始终通过「启动」按钮拉起桌面应用，以注入 --force-webrtc-ip-handling-policy=disable_non_proxied_udp 防泄露参数。".to_string(),
        )
    };
    escalate(&mut overall, d4_status);
    checks.push(json!({
        "key": "env_consistency",
        "title": "4. 时区 / WebRTC / Profile 环境一致性",
        "status": d4_status,
        "summary": d4_summary,
        "detail": d4_detail,
        "advice": d4_advice,
    }));

    // 维度 5：并发连接、STUN 审计与同 IP 撞车检测
    let traffic_snap = coord
        .proxy_server
        .get_traffic_snapshots()
        .into_iter()
        .find(|t| t.seat_id == seat.id);
    let active_conns = traffic_snap.as_ref().map(|t| t.active_connections).unwrap_or(0);
    let recent_conns = coord.proxy_server.get_recent_connections(Some(&seat.id), 30);
    let stun_hits = recent_conns
        .iter()
        .filter(|c| c.target_port == 3478 || c.target_port == 19302)
        .count();
    let seat_alerts = aph_net::NodePurityAnalyzer::evaluate_seat_risks(
        &all_seats,
        &all_instances,
        &all_nodes,
        None,
    );
    let shared_with: Vec<String> = seat_alerts
        .iter()
        .find(|a| a.seat_id == seat.id)
        .map(|a| a.shared_exit_ip_seats.clone())
        .unwrap_or_default();

    let (d5_status, d5_summary, d5_detail, d5_advice) = if !shared_with.is_empty() || stun_hits > 0 {
        let mut parts = Vec::new();
        if !shared_with.is_empty() {
            parts.push(format!("与 {} 共用同一出口 IP", shared_with.join("、")));
        }
        if stun_hits > 0 {
            parts.push(format!("近期捕获 {stun_hits} 次 STUN (3478/19302) 探测"));
        }
        (
            "warn",
            parts.join(" · "),
            format!("当前活跃并发流: {active_conns} · 熔断拦截: {}", traffic_snap.as_ref().map(|t| t.kill_switch_blocked_count).unwrap_or(0)),
            "建议为不同主力 AI 账号分配独立静态出口 IP（一席一 IP），并避免未带 WebRTC 防护参数直启客户端。".to_string(),
        )
    } else if active_conns >= 24 {
        (
            "warn",
            format!("当前并发流偏高 ({active_conns} 活跃连接)"),
            "短时间超高并发会话可能触发 Anthropic / OpenAI 行为图谱限流".to_string(),
            "建议降低并发 Agent 数量或开启「省流分流」将非 AI 请求分流至机房节点。".to_string(),
        )
    } else {
        (
            "ok",
            format!("独占出口 IP · 并发健康 ({active_conns} 活跃流)"),
            format!("无同 IP 撞车席位 · 近期 STUN 泄露探测 0 次 · 熔断锁 {}", if seat.kill_switch_enabled { "已开启" } else { "未开启" }),
            "当前会话并发与 IP 隔离处于理想状态。".to_string(),
        )
    };
    escalate(&mut overall, d5_status);
    checks.push(json!({
        "key": "concurrency_isolation",
        "title": "5. 并发节奏、STUN 与同 IP 隔离审计",
        "status": d5_status,
        "summary": d5_summary,
        "detail": d5_detail,
        "advice": d5_advice,
    }));

    ok_json(json!({
        "seatId": seat.id,
        "seatName": seat.name,
        "overall": overall,
        "checkedAt": chrono::Local::now().fixed_offset(),
        "probe": probe,
        "checks": checks,
    }))
}

async fn api_seats_toggle_all(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<ToggleAllSeatsRequest>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    for seat in &mut d.seats {
        seat.enabled = req.enabled;
    }
    let _ = coord.store.save(&d);
    coord.bump_revision();
    if !coord.is_verify_only {
        let eff = build_effective_seats(&d);
        coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
    }
    HubEventLogger::default_logger().info(
        "PROXY",
        if req.enabled {
            "已一键开启全部 AI 席位独立端口"
        } else {
            "已一键暂停全部 AI 席位监听"
        },
    );
    ok_json(d.seats.clone())
}

async fn api_seats_reorder(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<ReorderSeatsRequest>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let mut idx = 1i32;
    let mut assigned = HashSet::new();
    for seat_id in &req.ordered_seat_ids {
        if let Some(s) = d
            .seats
            .iter_mut()
            .find(|x| x.id.eq_ignore_ascii_case(seat_id))
        {
            s.sort_order = idx;
            idx += 1;
            assigned.insert(s.id.to_ascii_lowercase());
        }
    }
    let mut remaining_indices: Vec<usize> = d
        .seats
        .iter()
        .enumerate()
        .filter(|(_, s)| !assigned.contains(&s.id.to_ascii_lowercase()))
        .map(|(i, _)| i)
        .collect();
    remaining_indices.sort_by_key(|&i| d.seats[i].sort_order);
    for i in remaining_indices {
        d.seats[i].sort_order = idx;
        idx += 1;
    }

    d.preferences.seat_sort_mode = "manual".to_string();
    let _ = coord.store.save(&d);
    coord.bump_revision();
    let mut ordered = d.seats.clone();
    ordered.sort_by(|a, b| {
        (if a.is_pinned { 0 } else { 1 })
            .cmp(&(if b.is_pinned { 0 } else { 1 }))
            .then_with(|| a.sort_order.cmp(&b.sort_order))
    });
    ok_json(ordered)
}

async fn api_seat_restart(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    if coord.is_verify_only {
        return ok_json(json!({
            "ok": false,
            "message": "验证预览模式不终止或重启外部应用进程"
        }));
    }

    let (seat, bound_node, relay_node, iso, seats_all) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = d.seats.iter().find(|s| s.id == id).cloned() else {
            return err_json(StatusCode::NOT_FOUND, "未找到席位");
        };
        let bn = s
            .bound_node_id
            .as_deref()
            .and_then(|bid| d.nodes.iter().find(|n| n.id == bid).cloned());
        let rn = s.relay_node_id.as_deref().and_then(|rid| {
            d.nodes
                .iter()
                .find(|n| n.id == rid && n.enabled)
                .cloned()
        });
        (s, bn, rn, d.isolation.clone(), d.seats.clone())
    };

    if let Some(ref bn) = bound_node {
        if bn.allow_insecure && !bn.insecure_approved {
            return ok_json(json!({
                "ok": false,
                "message": format!("重启预检拦截（已保留当前运行窗口）：节点「{}」声明跳过 TLS 校验且尚未批准风险", bn.name),
                "seatTakeovers": coord.takeover_service.inspect_all(&seats_all)
            }));
        }
    }

    if seat
        .expected_country_code
        .as_deref()
        .is_some_and(|c| !c.trim().is_empty())
    {
        let check = coord
            .health_checker
            .check_seat_country_guard(&seat, bound_node.as_ref(), &iso, relay_node.as_ref())
            .await;
        if !check.passed {
            HubEventLogger::default_logger()
                .warn("GUARD", format!("重启预检拦截 {}：{}", seat.name, check.reason));
            return ok_json(json!({
                "ok": false,
                "blockedByCountryGuard": true,
                "countryCheck": check,
                "message": format!("重启预检拦截（已保留当前运行窗口）：{}", check.reason),
                "seatTakeovers": coord.takeover_service.inspect_all(&seats_all)
            }));
        }
    } else if let Some(ref bn) = bound_node {
        if bn.protocol != ProxyProtocol::DIRECT_PHYSICAL && bn.status.eq_ignore_ascii_case("offline")
        {
            let ok_probe = if let Some(ref rn) = relay_node {
                tokio::time::timeout(
                    Duration::from_secs(10),
                    coord.health_checker.probe_exit_ip_via_chain(rn, bn, &iso),
                )
                .await
                .map(|r| r.ok)
                .unwrap_or(false)
            } else {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    coord.health_checker.probe_exit_ip_via_node(bn, &iso),
                )
                .await
                .map(|r| r.ok)
                .unwrap_or(false)
            };
            if !ok_probe {
                return ok_json(json!({
                    "ok": false,
                    "message": format!("重启预检失败（已保留当前运行窗口）：绑定线路「{}」当前离线不可达，请先切换可用节点", bn.name),
                    "seatTakeovers": coord.takeover_service.inspect_all(&seats_all)
                }));
            }
        }
    }

    {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = d.seats.iter().position(|s| s.id == id) {
            if !d.seats[idx].enabled {
                d.seats[idx].enabled = true;
                let _ = coord.store.save(&d);
                let eff = build_effective_seats(&d);
                coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
            }
        }
    }

    let (ok, message) = coord.takeover_service.graceful_restart_with_proxy(&seat).await;
    HubEventLogger::default_logger()
        .info("PROXY", format!("席位重启重连 {} (:{}) -> {message}", seat.name, seat.local_port));
    ok_json(json!({
        "ok": ok,
        "message": message,
        "seatTakeovers": coord.takeover_service.inspect_all(&seats_all)
    }))
}

async fn api_seat_focus(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let seat = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = d.seats.iter().find(|s| s.id == id).cloned() else {
            return err_json(StatusCode::NOT_FOUND, "未找到席位");
        };
        s
    };
    let svc = Arc::clone(&coord.takeover_service);
    let (ok, message) = tokio::task::spawn_blocking(move || svc.focus_seat_window(&seat))
        .await
        .unwrap_or_else(|_| (false, "唤起目标窗口任务异常".to_string()));
    ok_json(json!({ "ok": ok, "message": message }))
}

// ==================== 3.5 Managed Instances ====================

async fn api_get_instances(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    ok_json(d.instances.clone())
}

async fn api_create_instance(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<CreateInstanceRequest>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    match coord.instance_manager.create_instance(
        &mut d,
        &req.base_seat_id,
        &req.name,
        req.profile_dir.as_deref(),
        req.bound_node_id.as_deref(),
        req.extra_args.as_deref(),
        req.working_directory.as_deref(),
    ) {
        Ok(inst) => {
            if !coord.is_verify_only {
                let eff = build_effective_seats(&d);
                coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
            }
            coord.bump_revision();
            HubEventLogger::default_logger().info(
                "INSTANCE",
                format!("新建多开隔离实例「{}」(:{})", inst.name, inst.local_port),
            );
            ok_json(inst)
        }
        Err(msg) => err_json(StatusCode::BAD_REQUEST, msg),
    }
}

async fn api_update_instance(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateInstanceRequest>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(inst) = d
        .instances
        .iter_mut()
        .find(|i| i.id.eq_ignore_ascii_case(&id))
    else {
        return err_json(StatusCode::NOT_FOUND, "未找到多开实例");
    };
    if let Some(en) = req.enabled {
        inst.enabled = en;
    }
    if let Some(bid) = req.bound_node_id {
        inst.bound_node_id = bid;
    }
    if let Some(ks) = req.kill_switch_enabled {
        inst.kill_switch_enabled = ks;
    }
    if let Some(name) = req.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        inst.name = name.to_string();
    }
    if let Some(ea) = req.extra_args {
        let t = ea.trim();
        inst.extra_args = if t.is_empty() { None } else { Some(t.to_string()) };
    }
    if let Some(wd) = req.working_directory {
        let t = wd.trim();
        inst.working_directory = if t.is_empty() { None } else { Some(t.to_string()) };
    }
    let updated = inst.clone();
    let _ = coord.store.save(&d);
    coord.bump_revision();
    if !coord.is_verify_only {
        let eff = build_effective_seats(&d);
        coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
    }
    ok_json(updated)
}

async fn api_delete_instance(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<CleanupDirQuery>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let (ok, message) =
        coord
            .instance_manager
            .delete_instance(&mut d, &id, q.cleanup_dir == Some(true), None);
    if !ok {
        return err_json(StatusCode::NOT_FOUND, message);
    }
    if !coord.is_verify_only {
        let eff = build_effective_seats(&d);
        coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
    }
    coord.bump_revision();
    ok_json(json!({ "ok": true, "message": message }))
}

async fn api_launch_instance(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    if coord.is_verify_only {
        return ok_json(json!({ "ok": false, "message": "验证预览模式不拉起多开实例进程" }));
    }
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = d.instances.iter().position(|i| i.id.eq_ignore_ascii_case(&id)) else {
        return err_json(StatusCode::NOT_FOUND, "未找到多开实例");
    };
    if !d.instances[idx].enabled {
        d.instances[idx].enabled = true;
        let _ = coord.store.save(&d);
        let eff = build_effective_seats(&d);
        coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
    }
    let (ok, message) = coord.instance_manager.launch_instance(&mut d, &id);
    let inst = d.instances[idx].clone();
    HubEventLogger::default_logger().info(
        "INSTANCE",
        format!("启动多开实例 {} (:{}) -> {message}", inst.name, inst.local_port),
    );
    ok_json(json!({ "ok": ok, "message": message, "instance": inst }))
}

// ==================== 4. Isolation & Sing-box ====================

async fn api_get_isolation(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let iso = coord
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .isolation
        .to_redacted_copy();
    ok_json(json!({
        "settings": iso,
        "adapters": coord.nic_manager.get_adapters(),
        "lockedAdapter": coord.nic_manager.get_locked_adapter(),
        "sidecarEngine": coord.sidecar.get_status()
    }))
}

async fn api_rescan_isolation(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let preferred = coord
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .isolation
        .locked_physical_nic_id
        .clone();
    let adapters = coord.nic_manager.refresh(preferred.as_deref());
    ok_json(json!({
        "adapters": adapters,
        "lockedAdapter": coord.nic_manager.get_locked_adapter()
    }))
}

async fn api_update_isolation(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<IsolationUpdateRequest>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(nic_id) = req.locked_physical_nic_id {
        d.isolation.locked_physical_nic_id = Some(nic_id);
    }
    if let Some(v) = req.auto_bypass_virtual_nics {
        d.isolation.auto_bypass_virtual_nics = v;
    }
    if let Some(v) = req.tls_sni_recovery_enabled {
        d.isolation.tls_sni_recovery_enabled = v;
    }
    if let Some(v) = req.force_remote_dns {
        d.isolation.force_remote_dns = v;
    }
    if let Some(v) = req.direct_physical_doh_enabled {
        d.isolation.direct_physical_doh_enabled = v;
    }
    if let Some(ip) = req.doh_server_ip.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        d.isolation.doh_server_ip = ip.to_string();
    }
    if let Some(v) = req.global_kill_switch {
        d.isolation.global_kill_switch = v;
    }
    if let Some(v) = req.enable_ipv6 {
        d.isolation.enable_ipv6 = v;
    }
    if let Some(v) = req.auto_health_check_enabled {
        d.isolation.auto_health_check_enabled = v;
    }
    if let Some(v) = req.auto_health_check_minutes {
        d.isolation.auto_health_check_minutes = v.clamp(1, 60);
    }
    if let Some(v) = req.inject_web_rtc_guard {
        d.isolation.inject_web_rtc_guard = v;
    }
    if let Some(v) = req.align_exit_timezone_on_launch {
        d.isolation.align_exit_timezone_on_launch = v;
    }
    if let Some(v) = req.external_network_enabled {
        d.isolation.external_network_enabled = v;
    }
    if let Some(key) = req.ipqs_api_key {
        let clean = key.trim();
        if clean == "__CLEAR__" {
            d.isolation.ipqs_api_key = None;
            d.isolation.has_ipqs_api_key = false;
        } else if !clean.is_empty() {
            d.isolation.ipqs_api_key = Some(clean.to_string());
            d.isolation.has_ipqs_api_key = true;
        }
    }
    if let Some(key) = req.ip_api_is_key {
        let clean = key.trim();
        if clean == "__CLEAR__" {
            d.isolation.ip_api_is_key = None;
            d.isolation.has_ip_api_is_key = false;
        } else if !clean.is_empty() {
            d.isolation.ip_api_is_key = Some(clean.to_string());
            d.isolation.has_ip_api_is_key = true;
        }
    }

    let adapters = coord
        .nic_manager
        .refresh(d.isolation.locked_physical_nic_id.as_deref());
    let _ = coord.store.save(&d);
    coord.bump_revision();
    if !coord.is_verify_only {
        let eff = build_effective_seats(&d);
        coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
    }
    let locked = coord.nic_manager.get_locked_adapter();
    HubEventLogger::default_logger().info(
        "NIC",
        format!(
            "更新隔离策略（网卡={} · WebRTC防护={}）",
            locked.as_ref().map(|a| a.name.as_str()).unwrap_or("未锁定"),
            d.isolation.inject_web_rtc_guard
        ),
    );
    ok_json(json!({
        "settings": d.isolation.to_redacted_copy(),
        "adapters": adapters,
        "lockedAdapter": locked,
        "sidecarEngine": coord.sidecar.get_status()
    }))
}

async fn api_get_singbox(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    ok_json(coord.sidecar.get_status())
}

async fn api_install_singbox(
    State(coord): State<Arc<HubCoordinator>>,
    body: Option<Json<SingBoxInstallRequest>>,
) -> ApiResult {
    let proxy_url = body.and_then(|Json(r)| r.proxy_url);
    match coord.sidecar.install_latest(proxy_url.as_deref()).await {
        Ok((message, status)) => {
            if !coord.is_verify_only {
                let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                let eff = build_effective_seats(&d);
                coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
            }
            coord.bump_revision();
            ok_json(json!({ "ok": true, "message": message, "status": status }))
        }
        Err(msg) => ok_json(json!({
            "ok": false,
            "message": msg,
            "status": coord.sidecar.get_status()
        })),
    }
}

async fn api_set_singbox_path(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<SingBoxPathRequest>,
) -> ApiResult {
    let clean = req
        .binary_path
        .as_deref()
        .map(|s| s.trim().trim_matches('"'))
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref p) = clean {
        if !Path::new(p).is_file() {
            return err_json(StatusCode::BAD_REQUEST, format!("文件不存在：{p}"));
        }
    }
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    d.isolation.custom_sing_box_path = clean.clone();
    coord.sidecar.set_custom_binary_path(clean.as_deref());
    let _ = coord.store.save(&d);
    if !coord.is_verify_only {
        let eff = build_effective_seats(&d);
        coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
    }
    coord.bump_revision();
    ok_json(json!({
        "ok": true,
        "message": if clean.is_some() { "已绑定自定义 sing-box 路径" } else { "已恢复默认路径探测" },
        "status": coord.sidecar.get_status()
    }))
}

async fn api_stop_singbox(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    coord.sidecar.stop();
    ok_json(json!({
        "ok": true,
        "message": "已停止 sing-box 扩展引擎子进程",
        "status": coord.sidecar.get_status()
    }))
}

async fn api_import_singbox(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<SingBoxImportRequest>,
) -> ApiResult {
    match coord.sidecar.import_from_local_file(
        Path::new(req.local_path.trim().trim_matches('"')),
        req.expected_sha256.as_deref(),
    ) {
        Ok((message, status)) => {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            d.isolation.custom_sing_box_path = None;
            let _ = coord.store.save(&d);
            if !coord.is_verify_only {
                let eff = build_effective_seats(&d);
                coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
            }
            coord.bump_revision();
            ok_json(json!({ "ok": true, "message": message, "status": status }))
        }
        Err(msg) => ok_json(json!({
            "ok": false,
            "message": msg,
            "status": coord.sidecar.get_status()
        })),
    }
}

// ==================== 4.8 Preferences & WebDAV ====================

async fn api_get_preferences(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let p = coord
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .preferences
        .to_redacted_copy();
    ok_json(p)
}

async fn api_update_preferences(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<PreferencesUpdateRequest>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let p = &mut d.preferences;
    if let Some(ca) = req.close_action.as_deref() {
        if matches!(ca, "minimize_to_tray" | "exit") {
            p.close_action = ca.to_string();
        }
    }
    if let Some(tl) = req.tray_left_click_action.as_deref() {
        if matches!(tl, "toggle_flyout" | "show_main" | "toggle_mini") {
            p.tray_left_click_action = tl.to_string();
        }
    }
    if let Some(v) = req.mini_card_enabled {
        p.mini_card_enabled = v;
    }
    if let Some(v) = req.mini_card_x {
        p.mini_card_x = Some(v);
    }
    if let Some(v) = req.mini_card_y {
        p.mini_card_y = Some(v);
    }
    if let Some(u) = req.web_dav_url {
        let t = u.trim();
        p.web_dav_url = if t.is_empty() { None } else { Some(t.to_string()) };
    }
    if let Some(u) = req.web_dav_username {
        let t = u.trim();
        p.web_dav_username = if t.is_empty() { None } else { Some(t.to_string()) };
    }
    if let Some(pw) = req.web_dav_password {
        if pw != "••••••••" {
            p.web_dav_password = if pw.is_empty() { None } else { Some(pw) };
            p.has_web_dav_password = p.web_dav_password.is_some();
        }
    }
    if let Some(pp) = req.web_dav_sync_passphrase {
        if pp != "••••••••" {
            p.web_dav_sync_passphrase = if pp.is_empty() { None } else { Some(pp) };
            p.has_sync_passphrase = p.web_dav_sync_passphrase.is_some();
        }
    }
    if let Some(v) = req.web_dav_sync_accounts {
        p.web_dav_sync_accounts = v;
    }
    if let Some(cid) = req.agy_oauth_client_id {
        let t = cid.trim();
        p.agy_oauth_client_id = if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        };
    }
    if let Some(csec) = req.agy_oauth_client_secret {
        if csec != "••••••••" {
            let t = csec.trim();
            p.agy_oauth_client_secret = if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            };
            p.has_agy_oauth_client_secret = p.agy_oauth_client_secret.is_some();
        }
    }
    if let Some(sm) = req.seat_sort_mode.as_deref() {
        if matches!(sm, "frequency" | "manual") {
            p.seat_sort_mode = sm.to_string();
        }
    }
    if let Some(mins) = req.account_quota_refresh_minutes {
        p.account_quota_refresh_minutes = mins.clamp(0, 120);
        if p.account_quota_refresh_minutes == 0 {
            p.account_quota_smart_realtime = false;
        }
    }
    if let Some(smart) = req.account_quota_smart_realtime {
        p.account_quota_smart_realtime = smart;
        if smart && p.account_quota_refresh_minutes == 0 {
            p.account_quota_refresh_minutes = 5;
        }
    }
    if let Some(all) = req.account_quota_refresh_all {
        p.account_quota_refresh_all = all;
    }
    if let Some(inactive_mins) = req.inactive_account_quota_refresh_minutes {
        p.inactive_account_quota_refresh_minutes = inactive_mins.clamp(0, 10080);
    }
    if let Some(lang) = req.language.as_deref() {
        p.language = aph_core::normalize_language_pref(lang).to_string();
    }
    let redacted = p.to_redacted_copy();
    let _ = coord.store.save(&d);
    coord.bump_revision();
    ok_json(redacted)
}

async fn api_webdav_test(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<WebDavActionRequest>,
) -> ApiResult {
    let (url, user, pass) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let p = &d.preferences;
        let u = req
            .web_dav_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| p.web_dav_url.clone());
        let usr = req.web_dav_username.or_else(|| p.web_dav_username.clone());
        let pwd = req
            .web_dav_password
            .filter(|s| s != "••••••••")
            .or_else(|| p.web_dav_password.clone());
        (u, usr, pwd)
    };
    let Some(url) = url else {
        return ok_json(json!({ "ok": false, "message": "请先填写 WebDAV 地址" }));
    };
    let res = WebDavSyncService::test_connection(&url, user.as_deref(), pass.as_deref()).await;
    ok_json(json!({ "ok": res.ok, "message": res.message }))
}

async fn api_webdav_push(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<WebDavActionRequest>,
) -> ApiResult {
    let _wd_guard = coord.webdav_lock.lock().await;
    let (snapshot, url, user, pass, passphrase) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let p = &d.preferences;
        let u = req
            .web_dav_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| p.web_dav_url.clone());
        let usr = req.web_dav_username.or_else(|| p.web_dav_username.clone());
        let pwd = req
            .web_dav_password
            .filter(|s| s != "••••••••")
            .or_else(|| p.web_dav_password.clone());
        let pp = req
            .passphrase
            .filter(|s| s != "••••••••")
            .or_else(|| p.web_dav_sync_passphrase.clone());
        (d.clone(), u, usr, pwd, pp)
    };
    let Some(url) = url else {
        return ok_json(json!({ "ok": false, "message": "请先填写 WebDAV 地址" }));
    };
    let Some(passphrase) = passphrase.filter(|s| !s.trim().is_empty()) else {
        return ok_json(json!({ "ok": false, "message": "请设置加密同步口令（至少 12 位）" }));
    };
    let res = WebDavSyncService::push_backup(&snapshot, &url, user.as_deref(), pass.as_deref(), &passphrase)
        .await;
    if res.ok {
        if let Some(synced_at) = res.synced_at {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            d.preferences.last_web_dav_sync_at = Some(synced_at);
            let _ = coord.store.save(&d);
        }
    }
    ok_json(json!({
        "ok": res.ok,
        "message": res.message,
        "lastWebDavSyncAt": res.synced_at
    }))
}

async fn api_webdav_pull(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<WebDavActionRequest>,
) -> ApiResult {
    let _wd_guard = coord.webdav_lock.lock().await;
    let (url, user, pass, passphrase) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let p = &d.preferences;
        let u = req
            .web_dav_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| p.web_dav_url.clone());
        let usr = req.web_dav_username.or_else(|| p.web_dav_username.clone());
        let pwd = req
            .web_dav_password
            .filter(|s| s != "••••••••")
            .or_else(|| p.web_dav_password.clone());
        let pp = req
            .passphrase
            .filter(|s| s != "••••••••")
            .or_else(|| p.web_dav_sync_passphrase.clone());
        (u, usr, pwd, pp)
    };
    let (Some(url), Some(passphrase)) = (url, passphrase.filter(|s| !s.trim().is_empty())) else {
        return ok_json(json!({ "ok": false, "message": "请先填写 WebDAV 地址与同步解密口令" }));
    };
    let res = WebDavSyncService::pull_backup(&url, user.as_deref(), pass.as_deref(), &passphrase)
        .await;
    if !res.ok {
        return ok_json(json!({ "ok": false, "message": res.message }));
    }
    let Some(restored) = res.restored else {
        return ok_json(json!({ "ok": false, "message": res.message }));
    };

    let synced_at = utc_now_fixed();
    let profiles_root = coord.store.hub_dir().join("profiles");
    {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let restored = WebDavSyncService::sanitize_restored_document_for_local(
            &d,
            restored,
            &profiles_root,
        );
        d.isolation = restored.isolation;
        d.nodes = restored.nodes;
        d.seats = restored.seats;
        d.instances = restored.instances;
        d.subscriptions = restored.subscriptions;
        // 终审保护 + RT 防回滚合并：
        // 1) 若远端备份未启用账号同步（accounts 为空），保留本机现有账号与密码/2FA 档案；
        // 2) 若远端含账号池，逐账号保留较新的 RT/AT，避免旧备份覆盖本机刚轮换的新 Refresh Token
        if !restored.accounts.is_empty() {
            d.accounts = aph_core::WebDavSyncService::merge_accounts_prefer_fresher_tokens(
                &d.accounts,
                &restored.accounts,
            );
        }
        d.custom_pricings = restored.custom_pricings;
        d.quota_settings = restored.quota_settings;
        d.preferences.last_web_dav_sync_at = Some(synced_at);
        coord.pricing_catalog.set_custom_rules(&d.custom_pricings);
        coord.usage_service.recalculate_pricing();
        let _ = coord.store.save(&d);
        if !coord.is_verify_only {
            let eff = build_effective_seats(&d);
            coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
        }
    }
    coord.bump_revision();
    ok_json(json!({ "ok": true, "message": res.message, "lastWebDavSyncAt": synced_at }))
}

// ==================== 5. Stats, Quotas & Pricing ====================

async fn api_stats_dashboard(
    State(coord): State<Arc<HubCoordinator>>,
    Query(q): Query<DashboardQuery>,
) -> ApiResult {
    let range = q
        .range
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("today")
        .to_string();
    let app_f = q.app_filter.clone();
    let model_f = q.model_filter.clone();
    let page = q.page.unwrap_or(1);
    let page_size = q.page_size.unwrap_or(20);

    let c = Arc::clone(&coord);
    let data = tokio::task::spawn_blocking(move || {
        let traffic = c.proxy_server.get_traffic_snapshots();
        let mut dash = c.usage_service.query_dashboard(
            &range,
            app_f.as_deref(),
            model_f.as_deref(),
            page,
            page_size,
            &traffic,
            None,
        );
        let quota_doc = {
            let d = c.doc.lock().unwrap_or_else(|e| e.into_inner());
            HubStateDocument {
                seats: d.seats.clone(),
                instances: d.instances.clone(),
                nodes: d.nodes.clone(),
                subscriptions: d.subscriptions.clone(),
                quota_settings: d.quota_settings.clone(),
                ..HubStateDocument::default()
            }
        };
        let takeovers = c.takeover_service.inspect_all(&quota_doc.seats);
        let live = c.build_merged_live_quotas();
        dash.quota = Some(c.usage_service.build_quota_overview(
            &quota_doc,
            &traffic,
            Some(&takeovers),
            None,
            None,
            None,
            Some(&live),
        ));
        dash
    })
    .await
    .unwrap_or_default();
    ok_json(data)
}

async fn api_get_quota_settings(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let qs = coord
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .quota_settings
        .clone();
    ok_json(qs)
}

async fn api_update_quota_settings(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<QuotaBudgetSettings>,
) -> ApiResult {
    let (saved, refresh_doc) = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let warn = if req.warn_percent <= 0 {
            65
        } else {
            req.warn_percent
        }
        .clamp(10, 98);
        let crit = if req.critical_percent <= 0 {
            85
        } else {
            req.critical_percent
        }
        .clamp(warn + 1, 99);

        let mut cleaned_rules: HashMap<String, SeatQuotaRule> = HashMap::new();
        for (k, v) in req.seat_rules {
            let kt = k.trim();
            if kt.is_empty() {
                continue;
            }
            let mode = match v.billing_mode.as_str() {
                "subscription_windows" | "budget_usd" | "token_quota" => v.billing_mode.clone(),
                _ => "auto".to_string(),
            };
            let ext_cmd = v
                .external_command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let reset_dow = v.weekly_reset_day_of_week.filter(|&d| (0..=6).contains(&d));
            let reset_hour = reset_dow.map(|_| v.weekly_reset_hour.unwrap_or(0).clamp(0, 23));

            if mode == "auto"
                && !v.daily_budget_usd.is_some_and(|x| x > 0.0)
                && !v.primary_limit.is_some_and(|x| x > 0.0)
                && ext_cmd.is_none()
                && reset_dow.is_none()
                && v.reset_since.is_none()
            {
                continue;
            }

            cleaned_rules.insert(
                kt.to_string(),
                SeatQuotaRule {
                    billing_mode: mode,
                    primary_window_minutes: v
                        .primary_window_minutes
                        .filter(|&x| x > 0)
                        .map(|x| x.clamp(15, 44640)),
                    primary_limit: v
                        .primary_limit
                        .filter(|&x| x > 0.0)
                        .map(|x| (x * 10_000.0).round() / 10_000.0),
                    secondary_window_minutes: v
                        .secondary_window_minutes
                        .filter(|&x| x > 0)
                        .map(|x| x.clamp(15, 44640)),
                    secondary_limit: v
                        .secondary_limit
                        .filter(|&x| x > 0.0)
                        .map(|x| (x * 10_000.0).round() / 10_000.0),
                    daily_budget_usd: v
                        .daily_budget_usd
                        .filter(|&x| x > 0.0)
                        .map(|x| (x * 10_000.0).round() / 10_000.0),
                    weekly_reset_day_of_week: reset_dow,
                    weekly_reset_hour: reset_hour,
                    external_command: ext_cmd,
                    external_poll_minutes: if v.external_poll_minutes <= 0 {
                        5
                    } else {
                        v.external_poll_minutes
                    }
                    .clamp(3, 120),
                    reset_since: v.reset_since,
                },
            );
        }

        let new_cfg = QuotaBudgetSettings {
            daily_budget_usd: if req.daily_budget_usd > 0.0 {
                (req.daily_budget_usd * 100.0).round() / 100.0
            } else {
                0.0
            },
            monthly_budget_usd: if req.monthly_budget_usd > 0.0 {
                (req.monthly_budget_usd * 100.0).round() / 100.0
            } else {
                0.0
            },
            warn_percent: warn,
            critical_percent: crit,
            enable_claude_oauth_quota: req.enable_claude_oauth_quota,
            enable_copilot_quota: req.enable_copilot_quota,
            enable_cursor_quota: req.enable_cursor_quota,
            claude_oauth_poll_minutes: if req.claude_oauth_poll_minutes <= 0 {
                5
            } else {
                req.claude_oauth_poll_minutes
            }
            .clamp(5, 120),
            seat_rules: cleaned_rules,
        };
        d.quota_settings = new_cfg.clone();
        let _ = coord.store.save(&d);
        coord.bump_revision();
        HubEventLogger::default_logger().info(
            "QUOTA",
            format!(
                "已更新预算护栏与配额规则（日预算=${}，月预算=${}，Claude/Copilot/Cursor={}/{}/{}）",
                new_cfg.daily_budget_usd,
                new_cfg.monthly_budget_usd,
                new_cfg.enable_claude_oauth_quota,
                new_cfg.enable_copilot_quota,
                new_cfg.enable_cursor_quota
            ),
        );
        let rdoc = HubStateDocument {
            seats: d.seats.clone(),
            quota_settings: new_cfg.clone(),
            ..HubStateDocument::default()
        };
        (new_cfg, rdoc)
    };

    let c_bg = Arc::clone(&coord);
    tokio::spawn(async move {
        let c1 = c_bg
            .external_quota_provider
            .refresh_async(&refresh_doc, true)
            .await;
        let c2 = c_bg
            .claude_oauth_client
            .refresh_async(&refresh_doc, true)
            .await;
        let c3 = c_bg
            .multi_platform_quota_client
            .refresh_async(&refresh_doc, true)
            .await;
        if c1 || c2 || c3 {
            c_bg.bump_revision();
        }
    });

    ok_json(saved)
}

async fn api_quota_refresh(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let quota_doc = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        HubStateDocument {
            seats: d.seats.clone(),
            instances: d.instances.clone(),
            nodes: d.nodes.clone(),
            subscriptions: d.subscriptions.clone(),
            quota_settings: d.quota_settings.clone(),
            ..HubStateDocument::default()
        }
    };
    let _ = coord
        .external_quota_provider
        .refresh_async(&quota_doc, true)
        .await;
    let _ = coord
        .claude_oauth_client
        .refresh_async(&quota_doc, true)
        .await;
    let _ = coord
        .multi_platform_quota_client
        .refresh_async(&quota_doc, true)
        .await;
    coord.bump_revision();

    let traffic = coord.proxy_server.get_traffic_snapshots();
    let takeovers = coord.takeover_service.inspect_all(&quota_doc.seats);
    let live = coord.build_merged_live_quotas();
    let overview = coord.usage_service.build_quota_overview(
        &quota_doc,
        &traffic,
        Some(&takeovers),
        None,
        None,
        None,
        Some(&live),
    );
    ok_json(overview)
}

async fn api_conversation_audit(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(conversation_id): AxumPath<String>,
) -> ApiResult {
    let decoded = percent_decode(&conversation_id);
    match coord.usage_service.get_conversation_audit(&decoded) {
        Some(report) => ok_json(report),
        None => err_json(
            StatusCode::NOT_FOUND,
            format!("未找到会话审计记录: {decoded}"),
        ),
    }
}

async fn api_stats_sync(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let usage = Arc::clone(&coord.usage_service);
    let res = tokio::task::spawn_blocking(move || usage.sync_now())
        .await
        .map_err(|e| e.to_string());
    match res {
        Ok(sync_res) => ok_json(sync_res),
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn api_get_pricing(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    ok_json(coord.pricing_catalog.get_all_rules())
}

async fn api_upsert_pricing(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<PricingUpsertRequest>,
) -> ApiResult {
    let pat = req.pattern.trim();
    if pat.is_empty() {
        return err_json(StatusCode::BAD_REQUEST, "模型匹配前缀不能为空");
    }
    let display = if req.display_name.trim().is_empty() {
        pat.to_string()
    } else {
        req.display_name.trim().to_string()
    };
    {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.custom_pricings
            .retain(|r| !r.pattern.eq_ignore_ascii_case(pat));
        d.custom_pricings.insert(
            0,
            ModelPricingRule {
                pattern: pat.to_string(),
                display_name: display,
                input_per_million: req.input_per_million.max(0.0),
                output_per_million: req.output_per_million.max(0.0),
                cache_read_per_million: req.cache_read_per_million.max(0.0),
                cache_write_per_million: req.cache_write_per_million.max(0.0),
                is_custom: true,
            },
        );
        coord.pricing_catalog.set_custom_rules(&d.custom_pricings);
        coord.usage_service.recalculate_pricing();
        let _ = coord.store.save(&d);
    }
    ok_json(coord.pricing_catalog.get_all_rules())
}

async fn api_quota_reset_since(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(seat_id): AxumPath<String>,
    Query(q): Query<ClearQuery>,
) -> ApiResult {
    let clear = q.clear == Some(true);
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let key = d
        .quota_settings
        .seat_rules
        .keys()
        .find(|k| k.eq_ignore_ascii_case(&seat_id))
        .cloned()
        .unwrap_or_else(|| seat_id.clone());
    let rule = d
        .quota_settings
        .seat_rules
        .entry(key)
        .or_default();
    let ts = if clear {
        None
    } else {
        Some(Local::now().fixed_offset())
    };
    rule.reset_since = ts;
    let qs_snap = d.quota_settings.clone();
    let _ = coord.store.save(&d);
    coord.bump_revision();
    HubEventLogger::default_logger().info(
        "USAGE",
        if clear {
            format!("已恢复席位 {seat_id} 全量历史统计起点")
        } else {
            format!(
                "已标记席位 {seat_id} 换号统计起点：{}",
                ts.map(|t| t.format("%H:%M:%S").to_string())
                    .unwrap_or_default()
            )
        },
    );
    ok_json(json!({
        "seatId": seat_id,
        "resetSince": ts,
        "settings": qs_snap
    }))
}

// ==================== 6. Diagnostics, Updates & Open Repo ====================

async fn api_get_logs(Query(q): Query<LogsQuery>) -> ApiResult {
    let entries = HubEventLogger::default_logger().query(
        q.level.as_deref(),
        q.keyword.as_deref(),
        q.limit.unwrap_or(200),
    );
    ok_json(entries)
}

async fn api_clear_logs() -> ApiResult {
    HubEventLogger::default_logger().clear_memory();
    ok_json(json!({ "cleared": true }))
}

async fn api_update_check(
    State(coord): State<Arc<HubCoordinator>>,
    Query(q): Query<UpdateCheckQuery>,
) -> ApiResult {
    let ext_enabled = coord
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .isolation
        .external_network_enabled;
    if !ext_enabled && q.force != Some(true) {
        return ok_json(UpdateCheckReport {
            ok: true,
            current_version: ProjectMetadata::VERSION.to_string(),
            latest_version: ProjectMetadata::VERSION.to_string(),
            has_update: false,
            published_at: None,
            html_url: format!("{}/releases", ProjectMetadata::REPO_URL),
            release_notes: String::new(),
            asset_name: None,
            download_url: None,
            asset_size_bytes: None,
            sha256_sums_url: None,
            can_one_click_upgrade: false,
            error: Some("已开启离线隐私模式（ExternalNetworkEnabled=false），已跳过自动外网更新检查".to_string()),
        });
    }
    let fb = coord.resolve_fallback_local_proxy_url();
    let report = coord
        .update_service
        .check_for_update(q.proxy_url.as_deref(), fb.as_deref(), q.force == Some(true))
        .await;
    ok_json(report)
}

/// 编译期嵌入仓库根目录 CHANGELOG.md，作为升级成功弹窗「本版本核心升级亮点」的单一事实源
const EMBEDDED_CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

fn normalize_semver_tag(ver: &str) -> String {
    ver.trim()
        .trim_start_matches(['v', 'V'])
        .to_ascii_lowercase()
}

fn clean_changelog_inline(raw: &str) -> String {
    // 1. 将 Markdown 链接 [label](url) 收敛为纯文本 label
    let mut no_links = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(lb) = rest.find('[') {
        no_links.push_str(&rest[..lb]);
        let after_lb = &rest[lb + 1..];
        if let Some(rb) = after_lb.find("](") {
            let label = &after_lb[..rb];
            let after_mid = &after_lb[rb + 2..];
            if let Some(rp) = after_mid.find(')') {
                no_links.push_str(label);
                rest = &after_mid[rp + 1..];
                continue;
            }
        }
        no_links.push('[');
        rest = after_lb;
    }
    no_links.push_str(rest);

    // 2. 去除粗体与行内代码标记并压缩空白
    let stripped = no_links.replace("**", "").replace("__", "").replace('`', "");
    stripped
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn first_clause_summary(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // 优先在首句句号或分号处自然截断，保持弹窗紧凑易读
    let primary = trimmed
        .split(['。', '；'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed);
    let mut chars = primary.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn parse_changelog_sections(changelog: &str) -> Vec<(String, Vec<&str>)> {
    let mut sections: Vec<(String, Vec<&str>)> = Vec::new();
    for line in changelog.lines() {
        let trimmed = line.trim();
        if let Some(after) = trimmed.strip_prefix("## [") {
            if let Some(end) = after.find(']') {
                let ver = normalize_semver_tag(&after[..end]);
                if !ver.is_empty() {
                    sections.push((ver, Vec::new()));
                    continue;
                }
            }
        }
        if let Some((_, lines)) = sections.last_mut() {
            lines.push(line);
        }
    }
    sections
}

fn extract_section_highlights(lines: &[&str], max_items: usize, compact: bool) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    let mut idx = 0usize;
    while idx < lines.len() && items.len() < max_items {
        let line = lines[idx];
        // 顶层列表项（无缩进的 "- "）
        if let Some(body) = line.strip_prefix("- ") {
            let cleaned_head = clean_changelog_inline(body);
            let is_group_heading = cleaned_head.ends_with('：') || cleaned_head.ends_with(':');
            let head_title = cleaned_head
                .trim_end_matches(['：', ':'])
                .trim()
                .to_string();

            // 向前收集紧随其后的第一条缩进子项（若有）
            let mut first_sub: Option<String> = None;
            let mut next = idx + 1;
            while next < lines.len() {
                let nl = lines[next];
                let nt = nl.trim();
                if nt.is_empty() || nt == "---" {
                    next += 1;
                    continue;
                }
                if nl.starts_with("- ") || nt.starts_with("### ") || nt.starts_with("## ") {
                    break;
                }
                if first_sub.is_none() {
                    if let Some(sub_body) = nt.strip_prefix("- ") {
                        let c = clean_changelog_inline(sub_body);
                        if !c.is_empty() {
                            first_sub = Some(c);
                        }
                    }
                }
                next += 1;
            }
            idx = next;

            if head_title.is_empty() {
                continue;
            }
            let entry = if is_group_heading {
                if compact {
                    head_title
                } else if let Some(sub) = first_sub {
                    let brief = first_clause_summary(&sub, 72);
                    if brief.is_empty() {
                        head_title
                    } else {
                        format!("{head_title}：{brief}")
                    }
                } else {
                    head_title
                }
            } else if compact {
                first_clause_summary(&head_title, 72)
            } else {
                first_clause_summary(&head_title, 110)
            };
            items.push(entry);
            continue;
        }
        idx += 1;
    }

    // 若该版本区块仅有 ### 小节标题而无顶层列表项，回退提取小节标题
    if items.is_empty() {
        for line in lines {
            if items.len() >= max_items {
                break;
            }
            if let Some(h) = line.trim().strip_prefix("### ") {
                let cleaned = clean_changelog_inline(h)
                    .trim_start_matches(|c: char| !c.is_alphanumeric() && c as u32 > 127)
                    .trim()
                    .to_string();
                if !cleaned.is_empty() {
                    items.push(cleaned);
                }
            }
        }
    }
    items
}

/// 从 CHANGELOG.md 提取版本跃迁亮点：
/// - 单版本升级（如 v2.8.2 -> v2.8.3）：精准提取当前版本最多 5 条真实变更亮点
/// - 跨多版本升级（如 v2.8.0 -> v2.8.3）：自动聚合区间 `(previous, current]` 内各版本核心亮点并标注版本号
pub fn extract_changelog_highlights(
    changelog: &str,
    previous_version: Option<&str>,
    current_version: &str,
) -> Vec<String> {
    let sections = parse_changelog_sections(changelog);
    let cur = normalize_semver_tag(current_version);
    let prev = previous_version
        .map(normalize_semver_tag)
        .filter(|s| !s.is_empty() && s != &cur);

    if let Some(cur_idx) = sections.iter().position(|(v, _)| v == &cur) {
        let end_idx = prev
            .as_deref()
            .and_then(|p| {
                sections
                    .iter()
                    .enumerate()
                    .skip(cur_idx + 1)
                    .find(|(_, (v, _))| v == p)
                    .map(|(i, _)| i)
            })
            .unwrap_or(cur_idx + 1);

        let span = &sections[cur_idx..end_idx];
        if span.len() == 1 {
            let list = extract_section_highlights(&span[0].1, 5, false);
            if !list.is_empty() {
                return list;
            }
        } else {
            let mut merged = Vec::new();
            let per_ver = if span.len() <= 2 { 3 } else { 2 };
            for (ver, lines) in span {
                for item in extract_section_highlights(lines, per_ver, true) {
                    merged.push(format!("[v{ver}] {item}"));
                    if merged.len() >= 6 {
                        return merged;
                    }
                }
            }
            if !merged.is_empty() {
                return merged;
            }
        }
    } else if let Some((latest_ver, lines)) = sections.first() {
        let list = extract_section_highlights(lines, 4, false);
        if !list.is_empty() {
            return list
                .into_iter()
                .map(|s| format!("[v{latest_ver}] {s}"))
                .collect();
        }
    }

    vec![format!("已完成升级至 v{cur}，包含最新功能优化与稳定性修复")]
}

/// 针对英文/俄文界面提供结构化的近期版本升级亮点（与 CHANGELOG.md 对应，支持单版本与跨版本区间聚合）
fn localized_release_table(locale: &str) -> &'static [(&'static str, &'static [&'static str])] {
    if locale == "ru" {
        &[
            (
                "2.9.4",
                &[
                    "На карточках аккаунтов Antigravity и мультиплатформенного пула добавлена строка срока подписки с цветовой индикацией остатка дней, предупреждением за 7 дней и быстрым редактированием (+1 мес / +1 год / очистка).",
                    "Реализованы строгая проверка календарной даты (YYYY-MM-DD), защита от повторного восстановления после ручной очистки, сквозное извлечение даты подписки из Codex JWT, а также сохранение при синхронизации WebDAV и экспорте/импорте JSON, CSV и .aphbak.",
                ],
            ),
            (
                "2.9.1",
                &[
                    "Исправлена ошибка «Приложение повреждено» на macOS Apple Silicon: веб-ресурсы перенесены в стандартный путь Contents/Resources/wwwroot, добавлена пошаговая подпись ad-hoc codesign и строгая проверка целостности при сборке.",
                    "Добавлена автоматическая генерация иконки AppIcon.icns, полные метаданные Info.plist, ссылка на Applications и трёхъязычная инструкция первого запуска внутри DMG.",
                ],
            ),
            (
                "2.9.0",
                &[
                    "Полная локализация на английский (English) и русский (Русский) языки: 1 895 строго типизированных ключей во всех 16 экранах, системном трее и мини-окне с синхронизацией в реальном времени.",
                    "Добавлен быстрый переключатель языка в левой панели (中 / EN / RU) и 4-позиционный выбор в настройках (Как в системе / 简体中文 / English / Русский) с плавной миграцией старых конфигураций.",
                    "Подключён облегчённый шрифт Inter Cyrillic, 4-формная русская плюрализация, трёхъязычные OAuth-колбэки, подсказка системного трея и мастер установки Windows Inno Setup 6.",
                ],
            ),
            (
                "2.8.4",
                &[
                    "Двойная защита недельной квоты 7d Antigravity: отказ от неполного fallback-эндпоинта и запрет перезаписи полных 4-слотовых снимков неполными 2-слотовыми.",
                    "Динамическое окно обновления: ключевые изменения автоматически формируются из встроенного CHANGELOG для одного или нескольких пропущенных релизов.",
                    "Усиленная заметность «Перехват в 1 клик» и уведомлений: кнопка 36px вынесена в первый экран, а тосты стали контрастными карточками сверху по центру с прогресс-баром.",
                ],
            ),
            (
                "2.8.3",
                &[
                    "Закреплён единственный достоверный эндпоинт квот Antigravity (daily-cloudcode-pa.googleapis.com) в режиме Fail-Close без ложных 100% заглушек.",
                    "Исправлены запись квот при переключении аккаунта, защита от пустых корзин и корректное отображение 0% по протоколу Proto3.",
                    "Разделены журналы обновления квоты и продления токена; время синхронизации карточки строго привязано к quota.fetchedAt.",
                ],
            ),
            (
                "2.8.2",
                &[
                    "Нативный двухскачковый релей через sing-box detour (поддержка L2 → L2), строгий Fail-Close и сквозная проверка чистоты/страны по всей цепочке.",
                    "Замкнут цикл записи, проверки доступности и переключения для пользовательских API-релеев (Codex / Gemini / Claude / CLI).",
                    "Фронтенд переведён на единый путь сборки web/dist; удалён устаревший .NET 10 хост при сохранении обратной совместимости конфигурации.",
                ],
            ),
            (
                "2.8.1",
                &[
                    "Для полной 100% квоты без расхода показывается статус «Полный запас» вместо вводящего в заблуждение таймера 5h00m.",
                    "Локальный 30-секундный таймер в карточках плавно обновляет обратный отсчёт квоты, срок токена и относительное время синхронизации без сетевой нагрузки.",
                ],
            ),
            (
                "2.8.0",
                &[
                    "Автораспознавание статусов verify_required / region_blocked / banned на уровне Cloud Code и тихая первичная активация новых аккаунтов.",
                    "Автоматическая проверка с многоуровневыми предупреждениями (баннер, бейдж, трей, мини-окно) и безопасная предпроверка до закрытия IDE при переключении.",
                    "Изолированный браузер верификации через выделенный узел в один клик с отображением пароля / 2FA и автоматическим восстановлением статуса.",
                ],
            ),
        ]
    } else {
        &[
            (
                "2.9.4",
                &[
                    "Added membership expiry date display and inline quick editing (+1M / +1Y / clear) to Antigravity and multi-platform account cards with 7-day expiring and overdue alerts.",
                    "Added strict YYYY-MM-DD calendar validation, clear-suppression against refresh bounce-back, full-path Codex JWT subscription expiry extraction, and lossless preservation across WebDAV sync and JSON / CSV / .aphbak export-import.",
                ],
            ),
            (
                "2.9.1",
                &[
                    "Fixed the macOS Apple Silicon \"is damaged and can't be opened\" installer error by moving static assets to standard Contents/Resources/wwwroot and adding inside-out ad-hoc codesign with strict verification.",
                    "Added native AppIcon.icns generation, complete Info.plist metadata, an Applications drag target symlink, and a tri-lingual first-launch guide inside the DMG.",
                ],
            ),
            (
                "2.9.0",
                &[
                    "Full English and Russian localization across all 16 UI views, system tray quick panel, and floating mini card (1,895 strongly typed keys with instant cross-window sync).",
                    "Added quick language switcher in the left rail (中 / EN / RU) and 4-state selector in Settings (Follow System / 简体中文 / English / Русский) with seamless migration for existing users.",
                    "Added subset Inter Cyrillic font loading, Intl.PluralRules Russian/English pluralization, localized OAuth callback pages, dynamic Tauri tray tooltips, and a tri-lingual Windows Inno Setup 6 installer.",
                ],
            ),
            (
                "2.8.4",
                &[
                    "Dual safeguard for Antigravity 7d weekly quota: removed fallback to incomplete 5h-only endpoint and blocked partial 2-slot snapshots from overwriting full 4-slot snapshots.",
                    "Dynamic upgrade highlights modal: extracts real release highlights from embedded CHANGELOG for both single-version and multi-version jumps.",
                    "Higher visibility for One-Click Takeover & global toasts: promoted a 36px takeover action bar to the first screen and upgraded toasts to top-centered semantic cards with countdown bars.",
                ],
            ),
            (
                "2.8.3",
                &[
                    "Locked Antigravity quota sync to the authoritative daily-cloudcode-pa.googleapis.com endpoint with Fail-Close caching to eliminate false 100% overwrites.",
                    "Fixed account-switch precheck quota writeback, empty-bucket protection, and Proto3 omitted-zero 0% handling plus Gemini 4 model coverage.",
                    "Aligned sync timestamps to quota.fetchedAt and separated quota updates from token-only renewals in runtime logs.",
                ],
            ),
            (
                "2.8.2",
                &[
                    "Full two-hop relay matrix with native sing-box detour (L2 → L2), strict Fail-Close boundaries, and end-to-end purity/geo/split verification.",
                    "Completed config writeback and live auth/connectivity probing for custom API relays across Codex, Gemini, Claude, and CLI tools.",
                    "Unified frontend build output to web/dist and retired legacy .NET 10 host files while preserving seamless state upgrade compatibility.",
                ],
            ),
            (
                "2.8.1",
                &[
                    "Clarified untouched 100% quota display as Full & Ready instead of showing a misleading 5h00m reset countdown.",
                    "Added zero-network 30s local clock ticking on account cards for active reset countdowns, token TTL, and relative sync times.",
                ],
            ),
            (
                "2.8.0",
                &[
                    "Protocol-level Antigravity diagnostics for verify_required, region_blocked, and banned states plus silent onboarding for new accounts.",
                    "Automatic verification discovery with multi-tier alerts (banner, nav badge, tray, mini card) and non-destructive prechecks before switching accounts.",
                    "One-click isolated verification browser over the account's dedicated proxy node with synchronized password/2FA drawer and auto-recovery polling.",
                ],
            ),
        ]
    }
}

pub fn extract_localized_changelog_highlights(
    locale: &str,
    changelog: &str,
    previous_version: Option<&str>,
    current_version: &str,
) -> Vec<String> {
    if locale == "zh-CN" {
        return extract_changelog_highlights(changelog, previous_version, current_version);
    }
    let table = localized_release_table(locale);
    let cur = normalize_semver_tag(current_version);
    let prev = previous_version
        .map(normalize_semver_tag)
        .filter(|s| !s.is_empty() && s != &cur);

    if let Some(cur_idx) = table.iter().position(|(v, _)| *v == cur) {
        let end_idx = prev
            .as_deref()
            .and_then(|p| {
                table
                    .iter()
                    .enumerate()
                    .skip(cur_idx + 1)
                    .find(|(_, (v, _))| *v == p)
                    .map(|(i, _)| i)
            })
            .unwrap_or(cur_idx + 1);

        let span = &table[cur_idx..end_idx];
        if span.len() == 1 {
            return span[0].1.iter().map(|s| (*s).to_string()).collect();
        }
        let mut merged = Vec::new();
        let per_ver = if span.len() <= 2 { 3 } else { 2 };
        for (ver, items) in span {
            for item in items.iter().take(per_ver) {
                merged.push(format!("[v{ver}] {item}"));
                if merged.len() >= 6 {
                    return merged;
                }
            }
        }
        if !merged.is_empty() {
            return merged;
        }
    }

    if locale == "ru" {
        vec![format!(
            "Обновлено до v{cur}: включены последние улучшения функций и исправления стабильности."
        )]
    } else {
        vec![format!(
            "Upgraded to v{cur} with the latest feature improvements and stability fixes."
        )]
    }
}

async fn api_version_jump(
    State(coord): State<Arc<HubCoordinator>>,
    Query(q): Query<VersionJumpQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let current = ProjectMetadata::VERSION.to_string();
    let prev = d.preferences.last_run_version.clone();
    let accept_lang = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok());
    let effective_locale = match q
        .lang
        .as_deref()
        .map(aph_core::normalize_language_pref)
        .filter(|&l| l != "system")
    {
        Some(explicit) => explicit,
        None => aph_core::resolve_ui_locale(&d.preferences.language, accept_lang),
    };
    match prev.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            d.preferences.last_run_version = Some(current.clone());
            let _ = coord.store.save(&d);
            ok_json(json!({
                "jumped": false,
                "previousVersion": null,
                "currentVersion": current,
                "highlights": []
            }))
        }
        Some(p) if !p.eq_ignore_ascii_case(&current) => {
            let prev_str = p.to_string();
            d.preferences.last_run_version = Some(current.clone());
            let _ = coord.store.save(&d);
            let highlights = extract_localized_changelog_highlights(
                effective_locale,
                EMBEDDED_CHANGELOG,
                Some(&prev_str),
                &current,
            );
            ok_json(json!({
                "jumped": true,
                "previousVersion": prev_str,
                "currentVersion": current,
                "highlights": highlights
            }))
        }
        Some(p) => ok_json(json!({
            "jumped": false,
            "previousVersion": p,
            "currentVersion": current,
            "highlights": []
        })),
    }
}

async fn api_upgrade_status(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    ok_json(coord.update_service.get_progress())
}

async fn api_start_upgrade(
    State(coord): State<Arc<HubCoordinator>>,
    Query(q): Query<ProxyUrlQuery>,
) -> ApiResult {
    let fb = coord.resolve_fallback_local_proxy_url();
    let report = coord
        .update_service
        .check_for_update(q.proxy_url.as_deref(), fb.as_deref(), false)
        .await;
    if !report.ok || !report.has_update {
        return ok_json(json!({
            "started": false,
            "progress": UpgradeProgressSnapshot {
                state: "error".to_string(),
                target_version: Some(report.latest_version),
                message: if report.ok {
                    format!("当前 v{} 已是最新版本，无需升级。", report.current_version)
                } else {
                    format!("检查更新失败：{}", report.error.unwrap_or_default())
                },
                ..UpgradeProgressSnapshot::default()
            }
        }));
    }
    let ver = report.latest_version.clone();
    let asset = report.asset_name.clone().unwrap_or_default();
    let (started, snap) = coord
        .update_service
        .start_one_click_upgrade(report, q.proxy_url, fb);
    if started {
        HubEventLogger::default_logger()
            .info("UPDATE", format!("开始一键升级至 v{ver} ({asset})"));
    }
    ok_json(json!({ "started": started, "progress": snap }))
}

async fn api_open_repo(Query(q): Query<TargetUrlQuery>) -> ApiResult {
    let mut url_to_open = ProjectMetadata::REPO_URL.to_string();
    if let Some(t) = q.target_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let prefix = format!("{}/", ProjectMetadata::REPO_URL);
        if t.eq_ignore_ascii_case(ProjectMetadata::REPO_URL)
            || t.as_bytes()
                .get(..prefix.len())
                .is_some_and(|b| b.eq_ignore_ascii_case(prefix.as_bytes()))
        {
            url_to_open = t.to_string();
        }
    }
    match open_url_in_default_browser(&url_to_open) {
        Ok(()) => ok_json(json!({ "opened": true, "url": url_to_open })),
        Err(e) => ok_json(json!({ "opened": false, "url": url_to_open, "error": e })),
    }
}

// ==================== 7. Maintenance ====================

async fn api_maintenance_stats(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    ok_json(coord.maintenance_service.get_storage_stats())
}

async fn api_maintenance_cleanup(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let seat_snap = coord
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .seats
        .clone();
    coord.takeover_service.invalidate_cache();
    let takeovers = coord.takeover_service.inspect_all(&seat_snap);
    let active_ids: Vec<String> = takeovers
        .into_iter()
        .filter(|t| t.is_taken_over)
        .map(|t| t.seat_id)
        .collect();
    let res = coord.maintenance_service.cleanup_redundant_files(&active_ids);
    HubEventLogger::default_logger().info("MAINT", &res.message);
    ok_json(res)
}

// ==================== 工具函数 ====================

pub fn open_url_in_default_browser(url: &str) -> Result<(), String> {
    let parsed = Url::parse(url).map_err(|_| "无效 URL".to_string())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("仅允许打开 http:// 或 https:// 链接".to_string());
    }
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        // 直接调用 Win32 ShellExecuteW（对标 tauri-plugin-opener / cockpit-tools），
        // 彻底绕开 cmd.exe /c start 对 OAuth URL 中 '&' 查询参数的截断与命令注入风险。
        let op_wide: Vec<u16> = OsStr::new("open")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let url_wide: Vec<u16> = OsStr::new(parsed.as_str())
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op_wide.as_ptr(),
                url_wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            ) as isize
        };
        if rc <= 32 {
            // 极端环境下回退到 rundll32（同样不经 cmd.exe，不会截断 '&'）
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("rundll32.exe")
                .args(["url.dll,FileProtocolHandler", parsed.as_str()])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("无法打开默认浏览器 (ShellExecuteW={rc}): {e}"))?;
        }
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(parsed.as_str())
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(parsed.as_str())
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h1), Some(h2)) = (hex_v(bytes[i + 1]), hex_v(bytes[i + 2])) {
                out.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_v(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod version_jump_tests {
    use super::*;

    #[test]
    fn changelog_highlights_extracts_single_and_multi_version_spans() {
        // 1. 当前发版版本必须在真实 CHANGELOG.md 中解析出非空亮点，且不再包含历史硬编码旧文案
        let current_list =
            extract_changelog_highlights(EMBEDDED_CHANGELOG, None, ProjectMetadata::VERSION);
        assert!(
            !current_list.is_empty(),
            "当前版本 v{} 应能从 CHANGELOG.md 解析出非空亮点",
            ProjectMetadata::VERSION
        );
        assert!(
            current_list.iter().all(|s| !s.contains("38px 通栏")),
            "绝不应再返回早期写死的硬编码亮点: {current_list:?}"
        );

        // 2. 单版本升级（v2.8.2 -> v2.8.3）精准提取 v2.8.3 亮点
        let single = extract_changelog_highlights(EMBEDDED_CHANGELOG, Some("2.8.2"), "2.8.3");
        assert_eq!(single.len(), 3);
        assert!(single[0].contains("锁定 Antigravity 唯一权威配额端点"));
        assert!(single[1].contains("切号预检配额未落盘"));
        assert!(single[2].contains("对齐同步时间口径"));

        // 3. 跨多版本升级（v2.8.0 -> v2.8.3）聚合区间内多个版本的真实亮点并带版本号前缀
        let multi = extract_changelog_highlights(EMBEDDED_CHANGELOG, Some("2.8.0"), "2.8.3");
        assert!(multi.iter().any(|s| s.starts_with("[v2.8.3]")));
        assert!(multi.iter().any(|s| s.starts_with("[v2.8.2]")));
        assert!(multi.iter().any(|s| s.starts_with("[v2.8.1]")));
        assert!(multi.iter().all(|s| !s.starts_with("[v2.8.0]")));

        // 4. 空文档兜底
        let fallback = extract_changelog_highlights("", Some("2.8.2"), "2.8.3");
        assert_eq!(fallback.len(), 1);
        assert!(fallback[0].contains("v2.8.3"));
    }
}
