//! Antigravity 专线隔离沙箱浏览器与一次性 Fail-Close 代理隧道：
//! - 绝不改动 `doc.seats` 持久拓扑，也不抢占 `:17893` 主席位端口
//! - 为目标账号在 `127.0.0.1:0` 绑定独占临时代理，全量经由该账号绑定的专属出口节点（含前置中转）出站，
//!   节点不可达时严格 Fail-Close 返回 502，绝不降级宿主机物理网卡直连
//! - 使用独立沙箱目录 `<hub_dir>/profiles/agy-verify/<safe_account_id>` 拉起带地址栏的 Chromium 窗口
//!   （Chrome > Edge > Brave），彻底隔离宿主机日常浏览器 Cookie，并注入 WebRTC 防泄漏参数
//! - 窗口打开期间每 8 秒伴随静默探测验证是否通过（通过即刻推送前端变绿），关闭窗口时立即销毁端口并兜底复检

use aph_apps::{
    resolve_chromium_app_host_executable, sanitize_google_validation_url,
    DEFAULT_GOOGLE_VERIFY_URL,
};
use aph_core::{HubEventLogger, IsolationSettings, ProxyNode};
use aph_net::UpstreamConnector;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::coordinator::HubCoordinator;

type ApiResult = (StatusCode, Json<Value>);

const VERIFY_PROXY_HEADER_MAX_BYTES: usize = 32 * 1024;
const VERIFY_PROXY_READ_TIMEOUT: Duration = Duration::from_secs(10);
const VERIFY_PROXY_DIAL_TIMEOUT: Duration = Duration::from_secs(15);
const VERIFY_BROWSER_MAX_LIFETIME: Duration = Duration::from_secs(30 * 60);
const VERIFY_POLL_INITIAL_DELAY: Duration = Duration::from_secs(12);
const VERIFY_POLL_INTERVAL: Duration = Duration::from_secs(8);

fn ok_json<T: serde::Serialize>(v: T) -> ApiResult {
    (
        StatusCode::OK,
        Json(serde_json::to_value(v).unwrap_or_else(|_| json!({}))),
    )
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> ApiResult {
    (status, Json(json!({ "message": msg.into() })))
}

fn check_same_origin_header(headers: &HeaderMap) -> Result<(), ApiResult> {
    if let Some(sfs) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        let norm = sfs.trim();
        if !norm.eq_ignore_ascii_case("same-origin") && !norm.eq_ignore_ascii_case("none") {
            return Err(err_json(
                StatusCode::FORBIDDEN,
                "安全拦截：禁止跨站请求拉起本地专线隔离验证浏览器。",
            ));
        }
    }
    Ok(())
}

/// 一次性账号专属 Fail-Close 本地 HTTP/CONNECT 代理句柄（Drop 时自动销毁释放监听端口）
pub struct EphemeralVerifyProxy {
    pub port: u16,
    pub node_name: String,
    cancel: CancellationToken,
}

impl EphemeralVerifyProxy {
    pub fn shutdown(&self) {
        self.cancel.cancel();
    }
}

impl Drop for EphemeralVerifyProxy {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// 解析 `host:port`（兼容 `[::1]:443`、`example.com:443` 等格式）
fn parse_connect_authority(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = after.strip_prefix(':')?.parse::<u16>().ok()?;
        if host.is_empty() || port == 0 {
            return None;
        }
        return Some((host.to_string(), port));
    }
    let (host, port_str) = trimmed.rsplit_once(':')?;
    let port = port_str.parse::<u16>().ok()?;
    if host.trim().is_empty() || port == 0 {
        return None;
    }
    Some((host.trim().to_string(), port))
}

fn is_blocked_loopback_target(host: &str) -> bool {
    let clean = host.trim().trim_start_matches('[').trim_end_matches(']');
    if clean.eq_ignore_ascii_case("localhost") || clean.to_ascii_lowercase().ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return ip.is_loopback() || ip.is_unspecified();
    }
    false
}

/// 启动绑定在 `127.0.0.1:0` 的一次性账号专属 Fail-Close 代理监听器
pub async fn start_ephemeral_verify_proxy(
    connector: Arc<UpstreamConnector>,
    landing: ProxyNode,
    relay: Option<ProxyNode>,
    isolation: IsolationSettings,
    allow_loopback_target: bool,
) -> Result<EphemeralVerifyProxy, String> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .map_err(|e| format!("绑定临时隔离验证代理端口失败: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("获取临时验证代理端口失败: {e}"))?
        .port();
    let node_name = landing.name.clone();
    let cancel = CancellationToken::new();
    let bg_cancel = cancel.clone();

    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = bg_cancel.cancelled() => break,
                res = listener.accept() => res,
            };
            let (stream, _) = match accepted {
                Ok(pair) => pair,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };
            let conn = Arc::clone(&connector);
            let l_node = landing.clone();
            let r_node = relay.clone();
            let iso = isolation.clone();
            let conn_cancel = bg_cancel.clone();
            tokio::spawn(async move {
                let _ = tokio::select! {
                    _ = conn_cancel.cancelled() => Ok(()),
                    res = handle_ephemeral_proxy_conn(
                        stream,
                        conn,
                        l_node,
                        r_node,
                        iso,
                        allow_loopback_target,
                    ) => res,
                };
            });
        }
    });

    Ok(EphemeralVerifyProxy {
        port,
        node_name,
        cancel,
    })
}

async fn write_proxy_error(stream: &mut TcpStream, status_line: &str) {
    let resp = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.flush().await;
}

async fn handle_ephemeral_proxy_conn(
    mut client: TcpStream,
    connector: Arc<UpstreamConnector>,
    landing: ProxyNode,
    relay: Option<ProxyNode>,
    isolation: IsolationSettings,
    allow_loopback_target: bool,
) -> std::io::Result<()> {
    let _ = client.set_nodelay(true);
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        if buf.len() >= VERIFY_PROXY_HEADER_MAX_BYTES {
            write_proxy_error(&mut client, "431 Request Header Fields Too Large").await;
            return Ok(());
        }
        let n = match tokio::time::timeout(VERIFY_PROXY_READ_TIMEOUT, client.read(&mut tmp)).await {
            Ok(Ok(0)) => return Ok(()),
            Ok(Ok(n)) => n,
            _ => return Ok(()),
        };
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };

    let head_str = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head_str.split("\r\n");
    let first_line = lines.next().unwrap_or("").trim();
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("HTTP/1.1");

    if method.is_empty() || target.is_empty() {
        write_proxy_error(&mut client, "400 Bad Request").await;
        return Ok(());
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = parse_connect_authority(target) else {
            write_proxy_error(&mut client, "400 Bad Request").await;
            return Ok(());
        };
        if !allow_loopback_target && is_blocked_loopback_target(&host) {
            write_proxy_error(&mut client, "403 Forbidden").await;
            return Ok(());
        }

        // 严格 Fail-Close：仅经目标账号绑定的专属代理链路拨号，绝不回退宿主机物理网卡直连
        let dial_res = tokio::time::timeout(
            VERIFY_PROXY_DIAL_TIMEOUT,
            connector.connect_chain(relay.as_ref(), &landing, &host, port, &isolation),
        )
        .await;
        let mut upstream = match dial_res {
            Ok(Ok(s)) => s,
            _ => {
                write_proxy_error(&mut client, "502 Bad Gateway").await;
                return Ok(());
            }
        };

        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\nProxy-Agent: AgentProxyHub-Verify\r\n\r\n")
            .await?;
        if header_end < buf.len() {
            upstream.write_all(&buf[header_end..]).await?;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        return Ok(());
    }

    // 明文 HTTP 代理请求（例如代理健康探针、OCSP/CRL 证书吊销检查或重定向前跳）
    let parsed_url = match Url::parse(target) {
        Ok(u) if u.scheme() == "http" || u.scheme() == "https" => u,
        _ => {
            write_proxy_error(&mut client, "400 Bad Request").await;
            return Ok(());
        }
    };
    let Some(host) = parsed_url.host_str().map(str::to_string) else {
        write_proxy_error(&mut client, "400 Bad Request").await;
        return Ok(());
    };
    let port = parsed_url.port_or_known_default().unwrap_or(80);
    if !allow_loopback_target && is_blocked_loopback_target(&host) {
        write_proxy_error(&mut client, "403 Forbidden").await;
        return Ok(());
    }

    let dial_res = tokio::time::timeout(
        VERIFY_PROXY_DIAL_TIMEOUT,
        connector.connect_chain(relay.as_ref(), &landing, &host, port, &isolation),
    )
    .await;
    let mut upstream = match dial_res {
        Ok(Ok(s)) => s,
        _ => {
            write_proxy_error(&mut client, "502 Bad Gateway").await;
            return Ok(());
        }
    };

    let mut path_and_query = parsed_url.path().to_string();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(q) = parsed_url.query() {
        path_and_query.push('?');
        path_and_query.push_str(q);
    }

    let mut rewritten = String::with_capacity(header_end + 64);
    rewritten.push_str(&format!("{method} {path_and_query} {version}\r\n"));
    let mut has_host_header = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("proxy-connection:")
            || lower.starts_with("proxy-authorization:")
            || lower.starts_with("connection:")
        {
            continue;
        }
        if lower.starts_with("host:") {
            has_host_header = true;
        }
        rewritten.push_str(line);
        rewritten.push_str("\r\n");
    }
    if !has_host_header {
        if port == 80 {
            rewritten.push_str(&format!("Host: {host}\r\n"));
        } else {
            rewritten.push_str(&format!("Host: {host}:{port}\r\n"));
        }
    }
    rewritten.push_str("Connection: close\r\n\r\n");

    upstream.write_all(rewritten.as_bytes()).await?;
    if header_end < buf.len() {
        upstream.write_all(&buf[header_end..]).await?;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

/// 将账号 ID 清洗为安全的单段沙箱目录名（防路径穿越与特殊字符注入）
pub fn sanitize_verify_profile_segment(account_id: &str) -> String {
    let clean: String = account_id
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(64)
        .collect();
    if clean.is_empty() {
        "default".to_string()
    } else {
        clean
    }
}

/// 获取指定账号的独立 Chromium 验证沙箱目录：`<hub_dir>/profiles/agy-verify/<safe_account_id>`
pub fn verify_profile_dir_for_account(coord: &HubCoordinator, account_id: &str) -> PathBuf {
    let hub_dir = coord
        .store
        .state_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".agent-proxy-hub")
        });
    hub_dir
        .join("profiles")
        .join("agy-verify")
        .join(sanitize_verify_profile_segment(account_id))
}

/// 删除账号时同步清理其专属验证沙箱目录（忽略不存在或文件占用错误）
pub fn remove_verify_profile_dir_for_account(coord: &HubCoordinator, account_id: &str) {
    let dir = verify_profile_dir_for_account(coord, account_id);
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 构造专线隔离验证浏览器启动参数：
/// - 保留完整地址栏（便于核对 `accounts.google.com` 证书锁标与完成多步跳转/2FA 挑战）
/// - 强制使用独立 `--user-data-dir`，彻底隔离日常浏览器 Cookie
/// - 强制流量走一次性专属出口代理，`<-loopback>` 确保隔离重授权模式下的本地 OAuth 回调直通本机监听器
pub fn build_verify_browser_args(
    profile_dir: &Path,
    proxy_port: u16,
    target_url: &str,
    inject_webrtc_guard: bool,
) -> Vec<String> {
    let mut args = vec![
        "--new-window".to_string(),
        format!("--user-data-dir={}", profile_dir.to_string_lossy()),
        format!("--proxy-server=http://127.0.0.1:{proxy_port}"),
        "--proxy-bypass-list=<-loopback>;localhost;127.0.0.1;[::1]".to_string(),
    ];
    if inject_webrtc_guard {
        args.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_string());
    }
    args.push("--no-first-run".to_string());
    args.push("--no-default-browser-check".to_string());
    args.push(target_url.to_string());
    args
}

fn detect_host_chromium_browser(coord: &HubCoordinator) -> Option<(String, &'static str)> {
    let is_macos = cfg!(target_os = "macos");
    let app_data_local = if is_macos {
        coord
            .custom_user_home
            .clone()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Applications")
    } else {
        dirs::data_local_dir().unwrap_or_else(|| {
            coord
                .custom_user_home
                .clone()
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("AppData")
                .join("Local")
        })
    };
    let program_files = if is_macos {
        PathBuf::from("/Applications")
    } else {
        std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
    };
    let program_files_x86 = if is_macos {
        PathBuf::from("/Applications")
    } else {
        std::env::var_os("ProgramFiles(x86)")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"))
    };
    resolve_chromium_app_host_executable(
        &app_data_local,
        &program_files,
        &program_files_x86,
        is_macos,
    )
}

#[derive(Debug, Clone)]
struct ActiveVerifySessionInfo {
    mode: String,
    node_name: String,
    browser_label: String,
    proxy_port: u16,
    target_url: String,
    started_at: Instant,
}

fn active_verify_sessions() -> &'static Mutex<HashMap<String, ActiveVerifySessionInfo>> {
    static MAP: OnceLock<Mutex<HashMap<String, ActiveVerifySessionInfo>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VerifyBrowserLaunchRequest {
    /// "verify"（默认：打开验证链接并伴随每 8 秒自动复检）| "reauth"（在隔离沙箱浏览器中走专属出口 OAuth 重授权）
    #[serde(default)]
    pub mode: Option<String>,
}

/// `POST /api/accounts/antigravity/{id}/verify-browser`
pub async fn api_launch_agy_verify_browser(
    State(coord): State<Arc<HubCoordinator>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body_opt: Option<Json<VerifyBrowserLaunchRequest>>,
) -> ApiResult {
    if let Err(resp) = check_same_origin_header(&headers) {
        return resp;
    }
    if coord.is_verify_only {
        return err_json(
            StatusCode::FORBIDDEN,
            "当前处于只读验证预览模式，禁止拉起外部隔离验证浏览器。",
        );
    }

    let req = body_opt.map(|Json(v)| v).unwrap_or_default();
    let mode = match req.mode.as_deref().map(str::trim).unwrap_or("verify") {
        "reauth" => "reauth",
        _ => "verify",
    };

    let (acct_email, acct_label, bound_node_id, stored_verify_url) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(acct) = d
            .accounts
            .iter()
            .find(|a| a.id == id && a.platform.eq_ignore_ascii_case("antigravity"))
        else {
            return err_json(StatusCode::NOT_FOUND, "未找到目标 Antigravity 账号");
        };
        (
            acct.email.clone(),
            acct.label.clone(),
            acct.bound_node_id.clone(),
            acct.provider_meta.get("verify_url").cloned(),
        )
    };

    // 防重复拉起：若该账号隔离验证窗口已在运行（且未超过 30 分钟寿命），直接返回现有会话提示
    {
        let mut sessions = active_verify_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, v| v.started_at.elapsed() < VERIFY_BROWSER_MAX_LIFETIME);
        if let Some(existing) = sessions.get(&id) {
            return ok_json(json!({
                "ok": true,
                "alreadyRunning": true,
                "mode": existing.mode,
                "nodeName": existing.node_name,
                "browserLabel": existing.browser_label,
                "proxyPort": existing.proxy_port,
                "targetUrl": existing.target_url,
                "message": format!(
                    "该账号的隔离验证窗口（{} · 出口「{}」）已在运行中，请在已打开的浏览器窗口完成操作。",
                    existing.browser_label, existing.node_name
                ),
            }));
        }
    }

    let (landing, relay, isolation) =
        match crate::accounts_api::resolve_route_for_seat(&coord, "agy", bound_node_id.as_deref()) {
            Ok(r) => r,
            Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
        };

    let Some((browser_exe, browser_label)) = detect_host_chromium_browser(&coord) else {
        let fallback_url = sanitize_google_validation_url(stored_verify_url.as_deref());
        return err_json(
            StatusCode::PRECONDITION_FAILED,
            format!(
                "未检测到支持独立沙箱代理隔离的 Chromium 浏览器（Chrome / Edge / Brave）。为避免串本机 IP 与日常浏览器 Cookie，已拒绝裸开系统默认浏览器；请点击「复制验证链接」手动在代理浏览器打开：{fallback_url}"
            ),
        );
    };

    // 确定目标官方 URL（严格受控为 https://*.google.com）
    let mut oauth_session_id: Option<String> = None;
    let target_url = if mode == "reauth" {
        match crate::accounts_api::start_agy_oauth_session_internal(
            Arc::clone(&coord),
            bound_node_id.clone(),
            acct_label.clone(),
            Some(acct_email.as_str()),
        )
        .await
        {
            Ok((sid, auth_url, _redirect_uri)) => {
                oauth_session_id = Some(sid);
                sanitize_google_validation_url(Some(&auth_url))
            }
            Err(e) => return err_json(StatusCode::PRECONDITION_REQUIRED, e),
        }
    } else {
        sanitize_google_validation_url(
            stored_verify_url
                .as_deref()
                .or(Some(DEFAULT_GOOGLE_VERIFY_URL)),
        )
    };

    // 启动一次性账号专属 Fail-Close 本地代理端口
    let ephemeral_proxy = match start_ephemeral_verify_proxy(
        Arc::clone(&coord.connector),
        landing.clone(),
        relay.clone(),
        isolation.clone(),
        false,
    )
    .await
    {
        Ok(p) => p,
        Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let proxy_port = ephemeral_proxy.port;

    let profile_dir = verify_profile_dir_for_account(&coord, &id);
    if let Err(e) = std::fs::create_dir_all(&profile_dir) {
        ephemeral_proxy.shutdown();
        return err_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("创建账号隔离沙箱目录失败: {e}"),
        );
    }

    let args = build_verify_browser_args(
        &profile_dir,
        proxy_port,
        &target_url,
        isolation.inject_web_rtc_guard,
    );

    let mut child = match tokio::process::Command::new(&browser_exe)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            ephemeral_proxy.shutdown();
            return err_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("启动 {browser_label} 隔离验证窗口失败: {e}"),
            );
        }
    };

    {
        let mut sessions = active_verify_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sessions.insert(
            id.clone(),
            ActiveVerifySessionInfo {
                mode: mode.to_string(),
                node_name: landing.name.clone(),
                browser_label: browser_label.to_string(),
                proxy_port,
                target_url: target_url.clone(),
                started_at: Instant::now(),
            },
        );
    }

    HubEventLogger::default_logger().info(
        "ACCOUNT",
        format!(
            "已为 Antigravity 账号 ({acct_email}) 启动专线隔离{}窗口（浏览器={browser_label} · 专属出口={} · 临时端口=127.0.0.1:{proxy_port} · 严格Fail-Close）",
            if mode == "reauth" { "重授权" } else { "验证" },
            landing.name
        ),
    );

    // 后台生命周期守护：
    // 1) verify 模式下打开 12s 后每 8s 自动经专属出口静默探测，一旦验证通过立即转绿推前端（无需等关窗）
    // 2) 监听窗口退出 / 30 分钟超时 / 软件退出，立即释放临时代理端口并在必要时兜底复检一次
    let bg_coord = Arc::clone(&coord);
    let bg_id = id.clone();
    let bg_email = acct_email.clone();
    let bg_mode = mode.to_string();
    let bg_node_name = landing.name.clone();
    tokio::spawn(async move {
        let mut verified_healthy = false;
        let deadline = tokio::time::sleep(VERIFY_BROWSER_MAX_LIFETIME);
        tokio::pin!(deadline);
        let first_poll = tokio::time::sleep(VERIFY_POLL_INITIAL_DELAY);
        tokio::pin!(first_poll);
        let mut poll_started = false;
        let mut poll_ticker = tokio::time::interval(VERIFY_POLL_INTERVAL);
        poll_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let exited_normally = loop {
            tokio::select! {
                _ = bg_coord.shutdown_token.cancelled() => {
                    break false;
                }
                _ = &mut deadline => {
                    HubEventLogger::default_logger().info(
                        "ACCOUNT",
                        format!("Antigravity 账号 ({bg_email}) 临时验证代理隧道已达 30 分钟上限，自动回收端口 127.0.0.1:{proxy_port}"),
                    );
                    break true;
                }
                _ = child.wait() => {
                    break true;
                }
                _ = &mut first_poll, if bg_mode == "verify" && !poll_started && !verified_healthy => {
                    poll_started = true;
                    poll_ticker.reset();
                    if crate::accounts_api::probe_and_update_agy_account_quiet(&bg_coord, &bg_id)
                        .await
                        .unwrap_or(false)
                    {
                        verified_healthy = true;
                        HubEventLogger::default_logger().info(
                            "ACCOUNT",
                            format!("伴随检测确认 Antigravity 账号 ({bg_email}) 已通过验证，配额已自动同步恢复（出口={bg_node_name}）"),
                        );
                    }
                }
                _ = poll_ticker.tick(), if bg_mode == "verify" && poll_started && !verified_healthy => {
                    if crate::accounts_api::probe_and_update_agy_account_quiet(&bg_coord, &bg_id)
                        .await
                        .unwrap_or(false)
                    {
                        verified_healthy = true;
                        HubEventLogger::default_logger().info(
                            "ACCOUNT",
                            format!("伴随检测确认 Antigravity 账号 ({bg_email}) 已通过验证，配额已自动同步恢复（出口={bg_node_name}）"),
                        );
                    }
                }
            }
        };

        ephemeral_proxy.shutdown();
        if let Ok(mut sessions) = active_verify_sessions().lock() {
            sessions.remove(&bg_id);
        }

        // 若用户做完验证秒关窗口（尚未赶上下一次 8s 伴随检测），关窗瞬间自动兜底复检一次
        if exited_normally
            && !bg_coord.shutdown_token.is_cancelled()
            && bg_mode == "verify"
            && !verified_healthy
        {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if crate::accounts_api::probe_and_update_agy_account_quiet(&bg_coord, &bg_id)
                .await
                .unwrap_or(false)
            {
                HubEventLogger::default_logger().info(
                    "ACCOUNT",
                    format!("验证窗口关闭自动复检通过：Antigravity 账号 ({bg_email}) 已恢复绿灯与最新配额"),
                );
            }
        }
    });

    ok_json(json!({
        "ok": true,
        "alreadyRunning": false,
        "mode": mode,
        "nodeName": landing.name,
        "browserLabel": browser_label,
        "proxyPort": proxy_port,
        "targetUrl": target_url,
        "sessionId": oauth_session_id,
        "message": if mode == "reauth" {
            format!("已经由专属出口「{}」拉起 {} 独立沙箱重授权窗口，完成 Google 授权后将自动原位恢复此账号。", landing.name, browser_label)
        } else {
            format!("已经由专属出口「{}」拉起 {} 独立沙箱验证窗口（不串本机 IP 与日常 Cookie），完成验证后将自动感知变绿。", landing.name, browser_label)
        },
    }))
}
