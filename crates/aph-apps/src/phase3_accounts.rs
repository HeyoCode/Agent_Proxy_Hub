//! Phase 3 多应用账号管理引擎：四大扩展 AI IDE（Windsurf / Zed / Trae / CodeBuddy）
//! - 严格经由账号独立绑定节点（UpstreamConnector::connect_chain）执行登录、Token 续期与官方配额查询
//! - 零第三方 client_secret / Firebase API Key 硬编码：
//!   * Windsurf：浏览器 OAuth 环回（windsurf.com/windsurf/signin → register.windsurf.com RegisterUser）+ sk-ws- Key 导入
//!   * Zed：RSA-OAEP 2048 临时密钥对本地环回握手（zed.dev/native_app_signin）+ 原生 OS 凭据管理器（Windows CredReadW/CredWriteW）
//!   * Trae：国际版 (trae.ai) / 国内版 (trae.cn) 分区 OAuth 环回与 v1/v2 pay 账单配额 + storage.json 原子合并注入
//!   * CodeBuddy：国际版 (codebuddy.ai) / 国内版 (codebuddy.cn) 零端口 auth/state 轮询 + /v2/billing 资源包配额 + IDE/CLI 双端同步

use crate::agy_accounts::{http_json_over_node, OAuthError};
use crate::multi_accounts::{
    atomic_write_bytes, format_reset_countdown_from_ts, resolve_home_dir, tone_for_remaining,
    LocalPlatformCredential,
};
use aph_core::{AccountQuotaBucket, AccountQuotaSnapshot, IsolationSettings, ProxyNode};
use aph_net::UpstreamConnector;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Local, Utc};
use rand::RngCore;
use rsa::pkcs1::{DecodeRsaPrivateKey, EncodeRsaPrivateKey, EncodeRsaPublicKey};
use rsa::{Oaep, Pkcs1v15Encrypt, RsaPrivateKey, RsaPublicKey};
use serde_json::{json, Value};
use sha2::{Digest as Sha2Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use url::Url;

pub const PLATFORM_WINDSURF: &str = "windsurf";
pub const PLATFORM_ZED: &str = "zed";
pub const PLATFORM_TRAE: &str = "trae";
pub const PLATFORM_CODEBUDDY: &str = "codebuddy";

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

// ==================== 公共辅助 ====================

fn format_reset_hint_opt(ts: Option<i64>) -> Option<String> {
    ts.map(|t| format_reset_countdown_from_ts(t, Utc::now().timestamp()))
}

fn parse_iso_or_epoch_ts(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(n) = v.as_i64() {
        return Some(if n > 10_000_000_000 { n / 1000 } else { n });
    }
    if let Some(f) = v.as_f64() {
        let n = f as i64;
        return Some(if n > 10_000_000_000 { n / 1000 } else { n });
    }
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(n) = s.parse::<i64>() {
            return Some(if n > 10_000_000_000 { n / 1000 } else { n });
        }
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return Some(dt.timestamp());
        }
    }
    None
}

fn pick_str(v: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
    }
    None
}

fn pick_f64(v: &Value, keys: &[&str]) -> Option<f64> {
    for k in keys {
        if let Some(val) = v.get(*k) {
            if let Some(n) = val.as_f64() {
                return Some(n);
            }
            if let Some(n) = val.as_i64() {
                return Some(n as f64);
            }
            if let Some(s) = val.as_str().and_then(|s| s.trim().parse::<f64>().ok()) {
                return Some(s);
            }
        }
    }
    None
}

fn generate_random_hex(len_bytes: usize) -> String {
    let mut buf = vec![0u8; len_bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn map_http_oauth_err(platform_label: &str, status: u16, body: &str) -> OAuthError {
    let snippet: String = body.chars().take(200).collect();
    match status {
        429 => OAuthError::RateLimited(format!("{platform_label} 接口限流 (HTTP 429): {snippet}")),
        401 | 403 => OAuthError::Revoked(format!(
            "{platform_label} 凭据已失效或未授权 (HTTP {status}): {snippet}"
        )),
        _ => OAuthError::Protocol(format!("{platform_label} 请求失败 (HTTP {status}): {snippet}")),
    }
}

// ============================================================================
// 一、Windsurf (`windsurf`) — OAuth 环回 + RegisterUser + GetPlanStatus + state.vscdb
// ============================================================================

pub const WINDSURF_AUTH_BASE_URL: &str = "https://www.windsurf.com";
pub const WINDSURF_REGISTER_API_BASE_URL: &str = "https://register.windsurf.com";
pub const WINDSURF_DEFAULT_API_SERVER_URL: &str = "https://server.self-serve.windsurf.com";
pub const WINDSURF_FALLBACK_API_SERVER_URL: &str = "https://server.codeium.com";
pub const WINDSURF_PUBLIC_CLIENT_ID: &str = "3GUryQ7ldAeKEuD2obYnppsnmj58eP5u";

#[derive(Debug, Clone)]
pub struct WindsurfRegisteredUser {
    pub api_key: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub api_server_url: String,
}

/// 构造 Windsurf 官方浏览器登录地址（零 Firebase API Key 硬编码）
pub fn build_windsurf_oauth_authorize_url(redirect_uri: &str, state: &str) -> String {
    let mut params = url::form_urlencoded::Serializer::new(String::new());
    params.append_pair("response_type", "token");
    params.append_pair("client_id", WINDSURF_PUBLIC_CLIENT_ID);
    params.append_pair("redirect_uri", redirect_uri);
    params.append_pair("state", state);
    params.append_pair("prompt", "login");
    params.append_pair("redirect_parameters_type", "query");
    params.append_pair("workflow", "onboarding");
    format!("{WINDSURF_AUTH_BASE_URL}/windsurf/signin?{}", params.finish())
}

/// 解析 Windsurf 本地环回回调 URL（支持 query 与 fragment，返回 (token, state)）
pub fn parse_windsurf_oauth_callback(
    raw_input: &str,
    expected_state: Option<&str>,
) -> Result<(String, Option<String>), String> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Err("回调内容为空".to_string());
    }
    // 允许直接粘贴 sk-ws- Key
    if trimmed.starts_with("sk-ws-") {
        return Ok((trimmed.to_string(), None));
    }
    let normalized = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.starts_with('/') {
        format!("http://127.0.0.1{trimmed}")
    } else {
        format!("http://127.0.0.1/windsurf-auth-callback?{trimmed}")
    };
    let parsed = Url::parse(&normalized).map_err(|e| format!("无法解析 Windsurf 回调 URL: {e}"))?;
    let mut pairs: BTreeMap<String, String> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if let Some(frag) = parsed.fragment() {
        for (k, v) in url::form_urlencoded::parse(frag.as_bytes()) {
            pairs.entry(k.into_owned()).or_insert_with(|| v.into_owned());
        }
    }
    if let Some(err) = pairs.get("error").filter(|s| !s.is_empty()) {
        let desc = pairs.get("error_description").cloned().unwrap_or_default();
        return Err(format!("Windsurf 授权失败: {err} {desc}").trim().to_string());
    }
    let state = pairs.get("state").cloned();
    if let Some(exp) = expected_state.filter(|s| !s.is_empty()) {
        if let Some(ref got) = state {
            if got != exp {
                return Err("Windsurf OAuth state 校验不匹配".to_string());
            }
        }
    }
    let token = pairs
        .get("access_token")
        .or_else(|| pairs.get("api_key"))
        .or_else(|| pairs.get("token"))
        .or_else(|| pairs.get("id_token"))
        .cloned()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "Windsurf 回调缺少 access_token / api_key 参数".to_string())?;
    Ok((token, state))
}

/// 通过账号专属绑定节点调用 RegisterUser，将浏览器回调 token 换取为长期可用的 sk-ws- API Key
pub async fn register_windsurf_user_over_node(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    callback_token: &str,
) -> Result<WindsurfRegisteredUser, OAuthError> {
    // 若本身已是 sk-ws- API Key，直接复用
    if callback_token.trim().starts_with("sk-ws-") {
        return Ok(WindsurfRegisteredUser {
            api_key: callback_token.trim().to_string(),
            name: None,
            email: None,
            api_server_url: WINDSURF_DEFAULT_API_SERVER_URL.to_string(),
        });
    }
    let url = format!(
        "{WINDSURF_REGISTER_API_BASE_URL}/exa.seat_management_pb.SeatManagementService/RegisterUser"
    );
    let body = json!({ "firebaseIdToken": callback_token.trim() }).to_string();
    let headers = [
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
        ("User-Agent", BROWSER_UA),
    ];
    let (status, resp_body) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        &url,
        &headers,
        Some(("application/json", &body)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(map_http_oauth_err("Windsurf RegisterUser", status, &resp_body));
    }
    let v: Value = serde_json::from_str(&resp_body)
        .map_err(|e| OAuthError::Protocol(format!("解析 Windsurf RegisterUser 响应失败: {e}")))?;
    let api_key = pick_str(&v, &["apiKey", "api_key"])
        .ok_or_else(|| OAuthError::Protocol("Windsurf RegisterUser 响应缺少 apiKey".to_string()))?;
    let name = pick_str(&v, &["name", "userName"]);
    let email = pick_str(&v, &["email"]);
    let api_server_url = pick_str(&v, &["apiServerUrl", "api_server_url"])
        .unwrap_or_else(|| WINDSURF_DEFAULT_API_SERVER_URL.to_string());
    Ok(WindsurfRegisteredUser {
        api_key,
        name,
        email,
        api_server_url,
    })
}

/// 纯函数：解析 Windsurf GetPlanStatus + GetUserStatus 响应为规范配额快照
pub fn parse_windsurf_quota_snapshot(
    plan_status_resp: Option<&Value>,
    user_status_resp: Option<&Value>,
) -> (Option<String>, Option<String>, AccountQuotaSnapshot) {
    let user_status = user_status_resp
        .and_then(|v| v.get("userStatus"))
        .or(user_status_resp);
    let plan_status = plan_status_resp
        .and_then(|v| v.get("planStatus"))
        .or(plan_status_resp)
        .or_else(|| user_status.and_then(|u| u.get("planStatus")));
    let plan_info = plan_status
        .and_then(|v| v.get("planInfo"))
        .or_else(|| plan_status_resp.and_then(|v| v.get("planInfo")))
        .or_else(|| user_status.and_then(|v| v.get("planInfo")))
        .or_else(|| user_status_resp.and_then(|v| v.get("planInfo")));

    let email = user_status.and_then(|u| pick_str(u, &["email"]));
    let display_name = user_status.and_then(|u| pick_str(u, &["name", "displayName"]));

    let raw_plan_name = plan_info
        .and_then(|p| pick_str(p, &["planName", "plan_name", "teamsTier"]))
        .or_else(|| plan_status.and_then(|p| pick_str(p, &["planName", "plan_name"])))
        .unwrap_or_else(|| "Windsurf".to_string());
    let plan_upper = raw_plan_name.to_ascii_uppercase();
    let plan_tier = if plan_upper.contains("ENTERPRISE") {
        "ENTERPRISE"
    } else if plan_upper.contains("TEAM") {
        "TEAMS"
    } else if plan_upper.contains("PRO") || plan_upper.contains("ULTIMATE") {
        "PRO"
    } else if plan_upper.contains("TRIAL") {
        "TRIAL"
    } else {
        "FREE"
    }
    .to_string();

    let reset_ts = plan_status
        .and_then(|p| parse_iso_or_epoch_ts(p.get("planEnd").or_else(|| p.get("plan_end"))));
    let reset_hint = format_reset_hint_opt(reset_ts);

    let mut buckets = Vec::new();
    let avail_prompt = plan_status.and_then(|p| {
        pick_f64(p, &["availablePromptCredits", "available_prompt_credits"])
    });
    let used_prompt = plan_status.and_then(|p| {
        pick_f64(p, &["usedPromptCredits", "used_prompt_credits"])
    });
    let monthly_prompt = plan_info.and_then(|p| {
        pick_f64(p, &["monthlyPromptCredits", "monthly_prompt_credits"])
    });
    if avail_prompt.is_some() || used_prompt.is_some() || monthly_prompt.is_some() {
        let total = monthly_prompt
            .filter(|t| *t > 0.0)
            .or_else(|| match (avail_prompt, used_prompt) {
                (Some(a), Some(u)) if a + u > 0.0 => Some(a + u),
                _ => None,
            })
            .unwrap_or(500.0);
        let rem = avail_prompt
            .unwrap_or_else(|| (total - used_prompt.unwrap_or(0.0)).max(0.0));
        let pct = ((rem / total) * 100.0).round().clamp(0.0, 100.0) as i32;
        buckets.push(AccountQuotaBucket {
            key: "windsurf-prompt".to_string(),
            label: "Prompt Credits".to_string(),
            remaining_percent: pct,
            reset_at: reset_ts.and_then(|t| DateTime::from_timestamp(t, 0).map(|d| d.to_rfc3339())),
            reset_hint: reset_hint.clone(),
            tone: tone_for_remaining(pct).to_string(),
            period: Some("monthly".to_string()),
            blocked_by_weekly: false,
        });
    }

    let avail_flow = plan_status.and_then(|p| {
        pick_f64(p, &["availableFlowCredits", "available_flow_credits"])
    });
    let used_flow = plan_status.and_then(|p| {
        pick_f64(p, &["usedFlowCredits", "used_flow_credits"])
    });
    let monthly_flow = plan_info.and_then(|p| {
        pick_f64(p, &["monthlyFlowCredits", "monthly_flow_credits"])
    });
    if avail_flow.is_some() || used_flow.is_some() || monthly_flow.is_some() {
        let total = monthly_flow
            .filter(|t| *t > 0.0)
            .or_else(|| match (avail_flow, used_flow) {
                (Some(a), Some(u)) if a + u > 0.0 => Some(a + u),
                _ => None,
            })
            .unwrap_or(1500.0);
        let rem = avail_flow
            .unwrap_or_else(|| (total - used_flow.unwrap_or(0.0)).max(0.0));
        let pct = ((rem / total) * 100.0).round().clamp(0.0, 100.0) as i32;
        buckets.push(AccountQuotaBucket {
            key: "windsurf-flow".to_string(),
            label: "Flow Action Credits".to_string(),
            remaining_percent: pct,
            reset_at: reset_ts.and_then(|t| DateTime::from_timestamp(t, 0).map(|d| d.to_rfc3339())),
            reset_hint,
            tone: tone_for_remaining(pct).to_string(),
            period: Some("monthly".to_string()),
            blocked_by_weekly: false,
        });
    }

    let snap = AccountQuotaSnapshot {
        plan_tier: Some(plan_tier),
        plan_label: Some(raw_plan_name),
        subscription_expires_at: None,
        buckets,
        source: "oauth_api".to_string(),
        fetched_at: Some(Local::now().fixed_offset()),
        error: None,
    };
    (email, display_name, snap)
}

/// 校验 URL 为 HTTPS 且主机属于官方允许域名后缀白名单（防 SSRF 与恶意 OAuth 跳转）
pub fn is_allowed_https_host_suffix(url_str: &str, allowed_suffixes: &[&str]) -> bool {
    let Ok(parsed) = url::Url::parse(url_str.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    allowed_suffixes.iter().any(|suffix| {
        let s = suffix.to_ascii_lowercase();
        h == s || h.ends_with(&format!(".{s}"))
    })
}

pub const WINDSURF_ALLOWED_HOSTS: &[&str] = &["windsurf.com", "codeium.com"];
pub const TRAE_ALLOWED_HOSTS: &[&str] = &["trae.ai", "trae.cn", "marscode.com", "traeapi.us"];
pub const CODEBUDDY_ALLOWED_HOSTS: &[&str] = &["codebuddy.ai", "codebuddy.cn", "tencent.com"];

/// 通过账号专属绑定节点拉取 Windsurf 官方配额与用户信息
pub async fn fetch_windsurf_plan_and_quota(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    api_key: &str,
    api_server_url: Option<&str>,
) -> Result<(Option<String>, Option<String>, AccountQuotaSnapshot), OAuthError> {
    let base = api_server_url
        .map(str::trim)
        .filter(|s| is_allowed_https_host_suffix(s, WINDSURF_ALLOWED_HOSTS))
        .unwrap_or(WINDSURF_DEFAULT_API_SERVER_URL)
        .trim_end_matches('/');
    let metadata = json!({
        "apiKey": api_key.trim(),
        "ideName": "windsurf",
        "ideVersion": "1.9.0",
        "extensionName": "windsurf",
        "extensionVersion": "1.9.0",
    });
    let headers = [
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
        ("User-Agent", BROWSER_UA),
    ];

    let plan_url = format!("{base}/exa.seat_management_pb.SeatManagementService/GetPlanStatus");
    let plan_body = json!({ "metadata": metadata, "includeTopUpStatus": true }).to_string();
    let mut plan_val: Option<Value> = None;
    let mut last_err: Option<OAuthError> = None;
    match http_json_over_node(connector, relay, landing, iso, "POST", &plan_url, &headers, Some(("application/json", &plan_body))).await {
        Ok((s, b)) if (200..300).contains(&s) => {
            plan_val = serde_json::from_str(&b).ok();
        }
        Ok((s, b)) => {
            let e = map_http_oauth_err("Windsurf GetPlanStatus", s, &b);
            if matches!(e, OAuthError::RateLimited(_) | OAuthError::Revoked(_)) {
                return Err(e);
            }
            last_err = Some(e);
        }
        Err(e) => last_err = Some(e),
    }

    let user_url = format!("{base}/exa.seat_management_pb.SeatManagementService/GetUserStatus");
    let user_body = json!({ "metadata": metadata }).to_string();
    let mut user_val: Option<Value> = None;
    match http_json_over_node(connector, relay, landing, iso, "POST", &user_url, &headers, Some(("application/json", &user_body))).await {
        Ok((s, b)) if (200..300).contains(&s) => {
            user_val = serde_json::from_str(&b).ok();
        }
        Ok((s, b)) => {
            let e = map_http_oauth_err("Windsurf GetUserStatus", s, &b);
            if matches!(e, OAuthError::RateLimited(_) | OAuthError::Revoked(_)) {
                return Err(e);
            }
            if last_err.is_none() {
                last_err = Some(e);
            }
        }
        Err(e) => {
            if last_err.is_none() {
                last_err = Some(e);
            }
        }
    }

    if plan_val.is_none() && user_val.is_none() {
        return Err(last_err.unwrap_or_else(|| OAuthError::Protocol("Windsurf 配额查询无响应".to_string())));
    }
    Ok(parse_windsurf_quota_snapshot(plan_val.as_ref(), user_val.as_ref()))
}

/// 定位 Windsurf 本地 state.vscdb 路径
pub fn resolve_windsurf_vscdb_path(custom_home: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(home) = custom_home {
        let win_like = home
            .join("AppData")
            .join("Roaming")
            .join("Windsurf")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb");
        if win_like.is_file() {
            return Ok(win_like);
        }
        let linux_like = home
            .join(".config")
            .join("Windsurf")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb");
        if linux_like.is_file() {
            return Ok(linux_like);
        }
        return Ok(win_like);
    }
    #[cfg(windows)]
    if let Some(roaming) = dirs::config_dir() {
        return Ok(roaming
            .join("Windsurf")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb"));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        return Ok(home
            .join("Library")
            .join("Application Support")
            .join("Windsurf")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb"));
    }
    let home = resolve_home_dir(None)?;
    Ok(home
        .join(".config")
        .join("Windsurf")
        .join("User")
        .join("globalStorage")
        .join("state.vscdb"))
}

/// 只读捕获本机 Windsurf state.vscdb 中的当前激活账号（windsurfAuthStatus）
pub fn read_local_windsurf_credential(
    custom_home: Option<&Path>,
) -> Result<Option<LocalPlatformCredential>, String> {
    let db_path = resolve_windsurf_vscdb_path(custom_home)?;
    if !db_path.is_file() {
        return Ok(None);
    }
    let conn = rusqlite::Connection::open_with_flags(
        &db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("只读打开 Windsurf state.vscdb 失败: {e}"))?;

    let raw_val: Option<String> = conn
        .query_row(
            "SELECT value FROM ItemTable WHERE key = 'windsurfAuthStatus'",
            [],
            |row| {
                let r = row.get_ref(0)?;
                Ok(match r {
                    rusqlite::types::ValueRef::Text(b) | rusqlite::types::ValueRef::Blob(b) => {
                        String::from_utf8_lossy(b).into_owned()
                    }
                    _ => String::new(),
                })
            },
        )
        .ok();
    let Some(raw) = raw_val.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("解析 Windsurf windsurfAuthStatus JSON 失败: {e}"))?;
    let api_key = pick_str(&parsed, &["apiKey", "api_key"]);
    if api_key.is_none() {
        return Ok(None);
    }
    let email = pick_str(&parsed, &["email"]).unwrap_or_else(|| "windsurf-local@windsurf.ai".to_string());
    let display_name = pick_str(&parsed, &["name", "userName"]);
    let api_server_url = pick_str(&parsed, &["apiServerUrl", "api_server_url"])
        .unwrap_or_else(|| WINDSURF_DEFAULT_API_SERVER_URL.to_string());
    let plan_name = pick_str(&parsed, &["planName", "plan_name"]);

    let mut meta = BTreeMap::new();
    meta.insert("api_server_url".to_string(), api_server_url.clone());
    if !api_server_url.eq_ignore_ascii_case(WINDSURF_DEFAULT_API_SERVER_URL) {
        meta.insert("api_base_url".to_string(), api_server_url);
    }
    if let Some(ref pn) = plan_name {
        meta.insert("plan_name".to_string(), pn.clone());
    }
    let mut extra_secrets = BTreeMap::new();
    if let Some(ref k) = api_key {
        extra_secrets.insert("windsurf_api_key".to_string(), k.clone());
    }

    Ok(Some(LocalPlatformCredential {
        platform: PLATFORM_WINDSURF.to_string(),
        auth_mode: "oauth".to_string(),
        email,
        display_name,
        plan_tier: plan_name.map(|s| s.to_ascii_uppercase()),
        access_token: api_key.clone(),
        refresh_token: api_key,
        id_token: None,
        api_key: None,
        expiry_timestamp: 0,
        provider_meta: meta,
        extra_secrets,
        note: None,
    }))
}

/// 单 SQLite 事务原子写入目标 Windsurf 账号凭据到 state.vscdb（保留原 JSON 其他字段，失败自动回滚）
pub fn write_local_windsurf_credential(
    api_key: &str,
    email: &str,
    display_name: Option<&str>,
    api_server_url: Option<&str>,
    custom_home: Option<&Path>,
) -> Result<Vec<String>, String> {
    let db_path = resolve_windsurf_vscdb_path(custom_home)?;
    if !db_path.is_file() {
        return Err(format!(
            "未找到 Windsurf state.vscdb ({})，请先启动一次 Windsurf IDE",
            db_path.display()
        ));
    }
    let mut conn = rusqlite::Connection::open(&db_path)
        .map_err(|e| format!("打开 Windsurf state.vscdb 失败（请确认已关闭 Windsurf.exe）: {e}"))?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(3));
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("开启 Windsurf SQLite 事务失败: {e}"))?;

    let existing_raw: Option<String> = tx
        .query_row(
            "SELECT value FROM ItemTable WHERE key = 'windsurfAuthStatus'",
            [],
            |row| {
                let r = row.get_ref(0)?;
                Ok(match r {
                    rusqlite::types::ValueRef::Text(b) | rusqlite::types::ValueRef::Blob(b) => {
                        String::from_utf8_lossy(b).into_owned()
                    }
                    _ => String::new(),
                })
            },
        )
        .ok();
    let mut obj = existing_raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    obj.insert("apiKey".to_string(), Value::String(api_key.trim().to_string()));
    obj.insert("email".to_string(), Value::String(email.trim().to_string()));
    obj.insert(
        "name".to_string(),
        Value::String(display_name.unwrap_or(email).trim().to_string()),
    );
    let server_url = api_server_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(WINDSURF_DEFAULT_API_SERVER_URL);
    obj.insert("apiServerUrl".to_string(), Value::String(server_url.to_string()));

    let encoded = serde_json::to_string(&Value::Object(obj))
        .map_err(|e| format!("序列化 windsurfAuthStatus 失败: {e}"))?;
    tx.execute(
        "INSERT OR REPLACE INTO ItemTable (key, value) VALUES ('windsurfAuthStatus', ?1)",
        rusqlite::params![encoded],
    )
    .map_err(|e| format!("写入 windsurfAuthStatus 失败: {e}"))?;
    tx.commit()
        .map_err(|e| format!("提交 Windsurf SQLite 事务失败: {e}"))?;

    Ok(vec![db_path.to_string_lossy().into_owned()])
}

// ============================================================================
// 二、Zed (`zed`) — RSA-OAEP 2048 环回加密握手 + cloud.zed.dev + 原生系统凭据管理器
// ============================================================================

pub const ZED_SERVER_URL: &str = "https://zed.dev";
pub const ZED_CLOUD_BASE_URL: &str = "https://cloud.zed.dev";
pub const ZED_NATIVE_SIGNIN_URL: &str = "https://zed.dev/native_app_signin";

#[derive(Debug, Clone)]
pub struct ZedRsaKeyPair {
    pub private_key_der_b64: String,
    pub public_key_der_b64: String,
    pub fingerprint: String,
}

/// 生成 Zed 登录所需的 2048 位临时 RSA 密钥对（PKCS#1 DER URL-Safe Base64）
pub fn generate_zed_rsa_keypair() -> Result<ZedRsaKeyPair, String> {
    let mut rng = rand::thread_rng();
    let priv_key =
        RsaPrivateKey::new(&mut rng, 2048).map_err(|e| format!("生成 Zed RSA-2048 密钥对失败: {e}"))?;
    let pub_key = RsaPublicKey::from(&priv_key);
    let priv_der = priv_key
        .to_pkcs1_der()
        .map_err(|e| format!("编码 Zed RSA 私钥失败: {e}"))?;
    let pub_der = pub_key
        .to_pkcs1_der()
        .map_err(|e| format!("编码 Zed RSA 公钥失败: {e}"))?;
    let fp_hash = Sha256::digest(pub_der.as_bytes());
    let fp_hex: String = fp_hash.iter().take(6).map(|b| format!("{b:02x}")).collect();
    Ok(ZedRsaKeyPair {
        private_key_der_b64: URL_SAFE_NO_PAD.encode(priv_der.as_bytes()),
        public_key_der_b64: URL_SAFE_NO_PAD.encode(pub_der.as_bytes()),
        fingerprint: format!("sha256:{fp_hex}"),
    })
}

/// 构造 Zed 原生登录链接（携带本地环回端口与 RSA 公钥）
pub fn build_zed_native_signin_url(port: u16, public_key_b64: &str) -> String {
    format!("{ZED_NATIVE_SIGNIN_URL}?native_app_port={port}&native_app_public_key={public_key_b64}")
}

/// 使用临时 RSA 私钥解密 Zed 回调返回的加密 access_token（优先 OAEP-SHA256，兼容 PKCS#1 v1.5）
pub fn decrypt_zed_access_token(
    private_key_der_b64: &str,
    encrypted_token_b64: &str,
) -> Result<String, String> {
    let priv_der = URL_SAFE_NO_PAD
        .decode(private_key_der_b64.trim().trim_end_matches('='))
        .map_err(|e| format!("解码 Zed RSA 私钥 Base64 失败: {e}"))?;
    let priv_key = RsaPrivateKey::from_pkcs1_der(&priv_der)
        .map_err(|e| format!("解析 Zed RSA 私钥 DER 失败: {e}"))?;
    let cleaned = encrypted_token_b64.trim().trim_end_matches('=');
    let cipher = URL_SAFE_NO_PAD
        .decode(cleaned)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(encrypted_token_b64.trim()))
        .map_err(|e| format!("解码 Zed 密文 Base64 失败: {e}"))?;
    let plain = priv_key
        .decrypt(Oaep::new::<Sha256>(), &cipher)
        .or_else(|_| priv_key.decrypt(Pkcs1v15Encrypt, &cipher))
        .map_err(|e| format!("RSA-OAEP 解密 Zed access_token 失败: {e}"))?;
    String::from_utf8(plain).map_err(|e| format!("解密后的 Zed access_token 不是有效 UTF-8: {e}"))
}

/// 解析 Zed 本地环回回调 URL（提取 user_id 与加密 access_token）
pub fn parse_zed_oauth_callback(raw_input: &str) -> Result<(String, String), String> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Err("Zed 回调内容为空".to_string());
    }
    let normalized = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.starts_with('/') {
        format!("http://127.0.0.1{trimmed}")
    } else {
        format!("http://127.0.0.1/?{trimmed}")
    };
    let parsed = Url::parse(&normalized).map_err(|e| format!("解析 Zed 回调 URL 失败: {e}"))?;
    let pairs: BTreeMap<String, String> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let user_id = pairs
        .get("user_id")
        .cloned()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "Zed 回调缺少 user_id 参数".to_string())?;
    let access_token = pairs
        .get("access_token")
        .cloned()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "Zed 回调缺少 access_token 参数".to_string())?;
    Ok((user_id, access_token))
}

/// 纯函数：解析 Zed `/client/users/me` 响应为账号信息与规范配额快照
pub fn parse_zed_user_and_quota(
    user_raw: &Value,
    fallback_user_id: &str,
) -> (String, Option<String>, AccountQuotaSnapshot) {
    let user = user_raw.get("user").unwrap_or(user_raw);
    let login = pick_str(user, &["github_login", "login", "username", "email"])
        .unwrap_or_else(|| format!("zed-{fallback_user_id}"));
    let display_name = pick_str(user, &["name", "github_login", "login"]);

    let plan_raw = pick_str(user_raw, &["plan", "plan_v2", "plan_v3"])
        .or_else(|| pick_str(user, &["plan", "plan_name"]))
        .unwrap_or_else(|| "zed_free".to_string());
    let plan_lower = plan_raw.to_ascii_lowercase();
    let (plan_tier, plan_label) = if plan_lower.contains("enterprise") || plan_lower.contains("business") {
        ("ENTERPRISE".to_string(), "Zed Business".to_string())
    } else if plan_lower.contains("pro") {
        ("ZED PRO".to_string(), "Zed Pro".to_string())
    } else if plan_lower.contains("trial") {
        ("TRIAL".to_string(), "Zed Pro Trial".to_string())
    } else {
        ("FREE".to_string(), "Zed Free".to_string())
    };

    let usage = user_raw.get("usage").or_else(|| user_raw.get("current_usage"));
    let reset_ts = usage
        .and_then(|u| parse_iso_or_epoch_ts(u.get("period_end").or_else(|| u.get("resets_at"))))
        .or_else(|| parse_iso_or_epoch_ts(user_raw.get("subscription_period_end")));
    let reset_hint = format_reset_hint_opt(reset_ts);

    let mut buckets = Vec::new();
    // 1. Prompt / Model Requests 额度
    let req_obj = usage
        .and_then(|u| u.get("model_requests").or_else(|| u.get("prompts")))
        .or_else(|| user_raw.get("model_requests"));
    if let Some(ro) = req_obj {
        let used = pick_f64(ro, &["used", "amount", "count"]).unwrap_or(0.0);
        let limit_val = ro.get("limit");
        let is_unlimited = limit_val
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("unlimited"));
        if is_unlimited {
            buckets.push(AccountQuotaBucket {
                key: "zed-prompts".to_string(),
                label: "Prompt 额度".to_string(),
                remaining_percent: 100,
                reset_at: None,
                reset_hint: reset_hint.clone(),
                tone: "ok".to_string(),
                period: Some("unlimited".to_string()),
                blocked_by_weekly: false,
            });
        } else {
            let limit = pick_f64(ro, &["limit", "max", "entitlement"]).unwrap_or(500.0).max(1.0);
            let pct = (((limit - used).max(0.0) / limit) * 100.0).round().clamp(0.0, 100.0) as i32;
            buckets.push(AccountQuotaBucket {
                key: "zed-prompts".to_string(),
                label: "Prompt 额度".to_string(),
                remaining_percent: pct,
                reset_at: reset_ts.and_then(|t| DateTime::from_timestamp(t, 0).map(|d| d.to_rfc3339())),
                reset_hint: reset_hint.clone(),
                tone: tone_for_remaining(pct).to_string(),
                period: Some("monthly".to_string()),
                blocked_by_weekly: false,
            });
        }
    }

    // 2. Edit Predictions 额度
    let ep_obj = usage
        .and_then(|u| u.get("edit_predictions"))
        .or_else(|| user_raw.get("edit_predictions"));
    if let Some(eo) = ep_obj {
        let is_unlimited = eo
            .get("limit")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("unlimited"))
            || eo.get("unlimited").and_then(Value::as_bool).unwrap_or(false);
        if is_unlimited {
            buckets.push(AccountQuotaBucket {
                key: "zed-edit-predictions".to_string(),
                label: "Edit Predictions".to_string(),
                remaining_percent: 100,
                reset_at: None,
                reset_hint: Some("无限制".to_string()),
                tone: "ok".to_string(),
                period: Some("unlimited".to_string()),
                blocked_by_weekly: false,
            });
        } else {
            let used = pick_f64(eo, &["used", "count"]).unwrap_or(0.0);
            let limit = pick_f64(eo, &["limit", "max"]).unwrap_or(2000.0).max(1.0);
            let pct = (((limit - used).max(0.0) / limit) * 100.0).round().clamp(0.0, 100.0) as i32;
            buckets.push(AccountQuotaBucket {
                key: "zed-edit-predictions".to_string(),
                label: "Edit Predictions".to_string(),
                remaining_percent: pct,
                reset_at: reset_ts.and_then(|t| DateTime::from_timestamp(t, 0).map(|d| d.to_rfc3339())),
                reset_hint,
                tone: tone_for_remaining(pct).to_string(),
                period: Some("monthly".to_string()),
                blocked_by_weekly: false,
            });
        }
    }

    let snap = AccountQuotaSnapshot {
        plan_tier: Some(plan_tier),
        plan_label: Some(plan_label),
        subscription_expires_at: None,
        buckets,
        source: "oauth_api".to_string(),
        fetched_at: Some(Local::now().fixed_offset()),
        error: None,
    };
    (login, display_name, snap)
}

/// 通过账号专属绑定节点拉取 Zed `/client/users/me`
pub async fn fetch_zed_user_and_quota(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    user_id: &str,
    access_token: &str,
) -> Result<(String, Option<String>, AccountQuotaSnapshot), OAuthError> {
    let url = format!("{ZED_CLOUD_BASE_URL}/client/users/me");
    let auth = format!("{} {}", user_id.trim(), access_token.trim());
    let headers = [
        ("Authorization", auth.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
        ("User-Agent", BROWSER_UA),
    ];
    let (status, body) =
        http_json_over_node(connector, relay, landing, iso, "GET", &url, &headers, None).await?;
    if !(200..300).contains(&status) {
        return Err(map_http_oauth_err("Zed /client/users/me", status, &body));
    }
    let val: Value = serde_json::from_str(&body)
        .map_err(|e| OAuthError::Protocol(format!("解析 Zed /client/users/me 响应失败: {e}")))?;
    Ok(parse_zed_user_and_quota(&val, user_id))
}

fn zed_isolated_store_path(custom_home: &Path) -> PathBuf {
    custom_home.join(".zed").join("credentials.json")
}

#[cfg(windows)]
fn read_zed_windows_credential() -> Result<Option<(String, String)>, String> {
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };
    let target_wide: Vec<u16> = format!("zed:url={ZED_SERVER_URL}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe { CredReadW(target_wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
    if ok == 0 || cred_ptr.is_null() {
        return Ok(None);
    }
    let result = unsafe {
        let cred = &*cred_ptr;
        let user_id = if cred.UserName.is_null() {
            String::new()
        } else {
            let mut len = 0usize;
            while *cred.UserName.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(cred.UserName, len))
        };
        let token = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
            String::new()
        } else {
            let bytes = std::slice::from_raw_parts(
                cred.CredentialBlob,
                cred.CredentialBlobSize as usize,
            );
            String::from_utf8_lossy(bytes).trim().to_string()
        };
        CredFree(cred_ptr as *const _);
        if user_id.trim().is_empty() || token.trim().is_empty() {
            None
        } else {
            Some((user_id.trim().to_string(), token))
        }
    };
    Ok(result)
}

#[cfg(windows)]
fn write_zed_windows_credential(user_id: &str, access_token: &str) -> Result<String, String> {
    use windows_sys::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };
    let target_str = format!("zed:url={ZED_SERVER_URL}");
    let mut target_wide: Vec<u16> = target_str.encode_utf16().chain(std::iter::once(0)).collect();
    let mut user_wide: Vec<u16> = user_id.trim().encode_utf16().chain(std::iter::once(0)).collect();
    let mut blob: Vec<u8> = access_token.trim().as_bytes().to_vec();

    let cred = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: target_wide.as_mut_ptr(),
        Comment: std::ptr::null_mut(),
        LastWritten: unsafe { std::mem::zeroed() },
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: std::ptr::null_mut(),
        UserName: user_wide.as_mut_ptr(),
    };
    let ok = unsafe { CredWriteW(&cred, 0) };
    if ok == 0 {
        return Err("写入 Windows Credential Manager (zed:url=https://zed.dev) 失败".to_string());
    }
    Ok(format!("Windows Credential Manager ({target_str})"))
}

/// 读取本机 Zed 登录凭据（custom_home 隔离模式下读文件；真实 Windows 读 Credential Manager）
pub fn read_local_zed_credential(
    custom_home: Option<&Path>,
) -> Result<Option<LocalPlatformCredential>, String> {
    let pair: Option<(String, String)> = if let Some(home) = custom_home {
        let p = zed_isolated_store_path(home);
        if !p.is_file() {
            None
        } else {
            let raw = fs::read_to_string(&p).map_err(|e| format!("读取 Zed 隔离凭据失败: {e}"))?;
            let v: Value = serde_json::from_str(&raw).map_err(|e| format!("解析 Zed 凭据 JSON 失败: {e}"))?;
            let uid = pick_str(&v, &["user_id", "userId"]);
            let tok = pick_str(&v, &["access_token", "accessToken"]);
            uid.zip(tok)
        }
    } else {
        #[cfg(windows)]
        {
            read_zed_windows_credential()?
        }
        #[cfg(not(windows))]
        {
            let home = resolve_home_dir(None)?;
            let p = zed_isolated_store_path(&home);
            if p.is_file() {
                let raw = fs::read_to_string(&p).ok();
                raw.and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .and_then(|v| pick_str(&v, &["user_id", "userId"]).zip(pick_str(&v, &["access_token", "accessToken"])))
            } else {
                None
            }
        }
    };

    let Some((user_id, access_token)) = pair else {
        return Ok(None);
    };
    let mut meta = BTreeMap::new();
    meta.insert("zed_user_id".to_string(), user_id.clone());
    Ok(Some(LocalPlatformCredential {
        platform: PLATFORM_ZED.to_string(),
        auth_mode: "oauth".to_string(),
        email: format!("zed-{user_id}"),
        display_name: None,
        plan_tier: None,
        access_token: Some(access_token.clone()),
        refresh_token: Some(access_token),
        id_token: None,
        api_key: None,
        expiry_timestamp: 0,
        provider_meta: meta,
        extra_secrets: BTreeMap::new(),
        note: None,
    }))
}

/// 原子写入目标 Zed 账号凭据（真实 Windows 写 CredWriteW；隔离测试模式写 custom_home 文件）
pub fn write_local_zed_credential(
    user_id: &str,
    access_token: &str,
    custom_home: Option<&Path>,
) -> Result<Vec<String>, String> {
    if user_id.trim().is_empty() || access_token.trim().is_empty() {
        return Err("Zed 切号需要完整的 user_id 与 access_token".to_string());
    }
    if let Some(home) = custom_home {
        let p = zed_isolated_store_path(home);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建 Zed 目录失败: {e}"))?;
        }
        let body = serde_json::to_vec_pretty(&json!({
            "user_id": user_id.trim(),
            "access_token": access_token.trim(),
            "server_url": ZED_SERVER_URL,
        }))
        .map_err(|e| e.to_string())?;
        atomic_write_bytes(&p, &body)?;
        return Ok(vec![p.to_string_lossy().into_owned()]);
    }
    #[cfg(windows)]
    {
        let target = write_zed_windows_credential(user_id, access_token)?;
        Ok(vec![target])
    }
    #[cfg(not(windows))]
    {
        let home = resolve_home_dir(None)?;
        let p = zed_isolated_store_path(&home);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建 Zed 目录失败: {e}"))?;
        }
        let body = serde_json::to_vec_pretty(&json!({
            "user_id": user_id.trim(),
            "access_token": access_token.trim(),
            "server_url": ZED_SERVER_URL,
        }))
        .map_err(|e| e.to_string())?;
        atomic_write_bytes(&p, &body)?;
        Ok(vec![p.to_string_lossy().into_owned()])
    }
}

// ============================================================================
// 三、Trae (`trae`) — 国际版 (trae.ai) & 国内版 (trae.cn) + storage.json 原子注入
// ============================================================================

pub const TRAE_INTL_API_ORIGIN: &str = "https://growsg-normal.trae.ai";
pub const TRAE_CN_API_ORIGIN: &str = "https://api.trae.cn";
pub const TRAE_INTL_AUTH_DOMAIN: &str = "https://www.trae.ai";
pub const TRAE_CN_AUTH_DOMAIN: &str = "https://www.trae.cn";
pub const TRAE_PUBLIC_CLIENT_ID: &str = "ono9krqynydwx5";
pub const TRAE_STORAGE_AUTH_KEY: &str = "iCubeAuthInfo://icube.cloudide";
pub const TRAE_STORAGE_SERVER_KEY: &str = "iCubeServerData://icube.cloudide";
pub const TRAE_STORAGE_USERTAG_KEY: &str = "iCubeAuthInfo://usertag";

/// 规范化 Trae 版本区域（`"cn"` 国内版 / `"intl"` 国际版）
pub fn normalize_trae_region(raw: Option<&str>) -> String {
    let lower = raw.unwrap_or("").trim().to_ascii_lowercase();
    if lower == "cn" || lower == "china" || lower.contains("trae.cn") || lower == "china-north" {
        "cn".to_string()
    } else {
        "intl".to_string()
    }
}

pub fn resolve_trae_api_origin(region: &str, provider_meta: &BTreeMap<String, String>) -> String {
    if let Some(custom) = provider_meta
        .get("api_origin")
        .map(|s| s.trim())
        .filter(|s| is_allowed_https_host_suffix(s, TRAE_ALLOWED_HOSTS))
    {
        return custom.trim_end_matches('/').to_string();
    }
    if normalize_trae_region(Some(region)) == "cn" {
        TRAE_CN_API_ORIGIN.to_string()
    } else {
        TRAE_INTL_API_ORIGIN.to_string()
    }
}

/// 构造 Trae 国际版/国内版 OAuth 登录地址（先探测 GetLoginGuidance，失败回退官方 /authorization）
pub async fn start_trae_oauth_over_node(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    region: &str,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> String {
    let norm = normalize_trae_region(Some(region));
    let guidance_url = if norm == "cn" {
        "https://api.trae.cn/cloudide/api/v3/trae/GetLoginGuidance"
    } else {
        "https://api.marscode.com/cloudide/api/v3/trae/GetLoginGuidance"
    };
    let headers = [
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
        ("User-Agent", BROWSER_UA),
    ];
    let mut auth_origin = if norm == "cn" {
        TRAE_CN_AUTH_DOMAIN.to_string()
    } else {
        TRAE_INTL_AUTH_DOMAIN.to_string()
    };
    if let Ok((s, b)) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        guidance_url,
        &headers,
        Some(("application/json", "{}")),
    )
    .await
    {
        if (200..300).contains(&s) {
            if let Ok(v) = serde_json::from_str::<Value>(&b) {
                if let Some(host) = v
                    .pointer("/Result/LoginHost")
                    .or_else(|| v.pointer("/result/loginHost"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|h| !h.is_empty())
                {
                    let candidate = if host.starts_with("https://") {
                        host.trim_end_matches('/').to_string()
                    } else if host.starts_with("http://") {
                        String::new()
                    } else {
                        format!("https://{}", host.trim_end_matches('/'))
                    };
                    if is_allowed_https_host_suffix(&candidate, TRAE_ALLOWED_HOSTS) {
                        auth_origin = candidate;
                    }
                }
            }
        }
    }

    let mut params = url::form_urlencoded::Serializer::new(String::new());
    params.append_pair("client_id", TRAE_PUBLIC_CLIENT_ID);
    params.append_pair("redirect_uri", redirect_uri);
    params.append_pair("response_type", "code");
    params.append_pair("state", state);
    params.append_pair("code_challenge", code_challenge);
    params.append_pair("code_challenge_method", "S256");
    params.append_pair("plugin_version", "local");
    params.append_pair("app_version", "3.5.54");
    format!("{auth_origin}/authorization?{}", params.finish())
}

#[derive(Debug, Clone)]
pub struct TraeTokenBundle {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expiry_timestamp: i64,
    pub region: String,
    pub user_id: Option<String>,
    pub email: Option<String>,
    pub display_name: Option<String>,
}

/// 经由账号专属节点完成 Trae OAuth 换码（兼容国际版与国内版）
pub async fn exchange_trae_oauth_code_over_node(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    region: &str,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<TraeTokenBundle, OAuthError> {
    let norm = normalize_trae_region(Some(region));
    let origin = if norm == "cn" {
        TRAE_CN_API_ORIGIN
    } else {
        TRAE_INTL_API_ORIGIN
    };
    let urls = [
        format!("{origin}/trae/api/v3/oauth/ExchangeToken"),
        format!("{origin}/cloudide/api/v3/trae/oauth/ExchangeToken"),
    ];
    let payload = json!({
        "ClientID": TRAE_PUBLIC_CLIENT_ID,
        "ClientSecret": "-",
        "Code": code.trim(),
        "CodeVerifier": code_verifier.trim(),
        "RedirectURI": redirect_uri.trim(),
        "GrantType": "authorization_code",
    })
    .to_string();
    let headers = [
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
        ("User-Agent", BROWSER_UA),
    ];

    let mut last_err = OAuthError::Protocol("Trae ExchangeToken 未成功".to_string());
    for url in &urls {
        match http_json_over_node(connector, relay, landing, iso, "POST", url, &headers, Some(("application/json", &payload))).await {
            Ok((s, b)) if (200..300).contains(&s) => {
                if let Ok(v) = serde_json::from_str::<Value>(&b) {
                    let root = v.get("Result").or_else(|| v.get("result")).unwrap_or(&v);
                    if let Some(at) = pick_str(root, &["Token", "token", "AccessToken", "access_token"]) {
                        let rt = pick_str(root, &["RefreshToken", "refresh_token", "refreshToken"]);
                        let exp = parse_iso_or_epoch_ts(
                            root.get("TokenExpireAt")
                                .or_else(|| root.get("expiredAt"))
                                .or_else(|| root.get("expires_at")),
                        )
                        .unwrap_or_else(|| Utc::now().timestamp() + 86400 * 7);
                        let uid = pick_str(root, &["UserID", "userId", "uid"]);
                        let email = pick_str(root, &["Email", "email"]);
                        let name = pick_str(root, &["ScreenName", "Name", "nickname"]);
                        return Ok(TraeTokenBundle {
                            access_token: at,
                            refresh_token: rt,
                            expiry_timestamp: exp,
                            region: norm,
                            user_id: uid,
                            email,
                            display_name: name,
                        });
                    }
                }
            }
            Ok((s, b)) => last_err = map_http_oauth_err("Trae ExchangeToken", s, &b),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// 纯函数：解析 Trae（国际版 v1 / 国内版 v2）账单与额度响应
pub fn parse_trae_quota_snapshot(
    pay_status: Option<&Value>,
    ent_usage: Option<&Value>,
    region: &str,
) -> AccountQuotaSnapshot {
    let norm = normalize_trae_region(Some(region));
    let pay_root = pay_status
        .and_then(|v| v.get("Result").or_else(|| v.get("data")))
        .or(pay_status);
    let usage_root = ent_usage
        .and_then(|v| v.get("Result").or_else(|| v.get("data")))
        .or(ent_usage);

    let is_pro = pay_root
        .and_then(|r| {
            r.get("is_pro")
                .or_else(|| r.get("isPro"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(false)
        || pay_root
            .and_then(|r| pick_str(r, &["identity_str", "plan_name", "planName"]))
            .is_some_and(|s| s.to_ascii_lowercase().contains("pro"));

    let (plan_tier, plan_label) = if is_pro {
        if norm == "cn" {
            ("CN PRO".to_string(), "Trae CN Pro".to_string())
        } else {
            ("PRO".to_string(), "Trae Pro".to_string())
        }
    } else if norm == "cn" {
        ("CN FREE".to_string(), "Trae CN Free".to_string())
    } else {
        ("FREE".to_string(), "Trae Free".to_string())
    };

    let reset_ts = usage_root
        .and_then(|u| parse_iso_or_epoch_ts(u.get("reset_time").or_else(|| u.get("end_time"))))
        .or_else(|| pay_root.and_then(|p| parse_iso_or_epoch_ts(p.get("end_time"))));
    let reset_hint = format_reset_hint_opt(reset_ts);

    let mut buckets = Vec::new();
    // 1. Fast Requests（快速请求）
    if let Some(u) = usage_root {
        let fast_total = pick_f64(
            u,
            &[
                "fast_request_limit",
                "fastRequestLimit",
                "total_quota",
                "basic_quota",
            ],
        );
        let fast_used = pick_f64(
            u,
            &[
                "fast_request_used",
                "fastRequestUsed",
                "used_quota",
                "basic_used",
            ],
        );
        if let Some(total) = fast_total.filter(|t| *t > 0.0) {
            let used = fast_used.unwrap_or(0.0);
            let pct = (((total - used).max(0.0) / total) * 100.0).round().clamp(0.0, 100.0) as i32;
            buckets.push(AccountQuotaBucket {
                key: "trae-fast".to_string(),
                label: if norm == "cn" {
                    "快速请求额度".to_string()
                } else {
                    "Fast Requests".to_string()
                },
                remaining_percent: pct,
                reset_at: reset_ts.and_then(|t| DateTime::from_timestamp(t, 0).map(|d| d.to_rfc3339())),
                reset_hint: reset_hint.clone(),
                tone: tone_for_remaining(pct).to_string(),
                period: Some("monthly".to_string()),
                blocked_by_weekly: false,
            });
        }

        // 2. Extra / Bonus 附加包或慢速无限队列
        let extra_total = pick_f64(u, &["extra_quota", "bonus_quota", "extraFastRequestLimit"]);
        let extra_used = pick_f64(u, &["extra_used", "bonus_used", "extraFastRequestUsed"]);
        if let Some(et) = extra_total.filter(|t| *t > 0.0) {
            let eu = extra_used.unwrap_or(0.0);
            let pct = (((et - eu).max(0.0) / et) * 100.0).round().clamp(0.0, 100.0) as i32;
            buckets.push(AccountQuotaBucket {
                key: "trae-extra".to_string(),
                label: "Extra / Bonus 包".to_string(),
                remaining_percent: pct,
                reset_at: None,
                reset_hint: Some("附加包".to_string()),
                tone: tone_for_remaining(pct).to_string(),
                period: Some("bonus".to_string()),
                blocked_by_weekly: false,
            });
        } else if !buckets.is_empty() {
            buckets.push(AccountQuotaBucket {
                key: "trae-slow".to_string(),
                label: if norm == "cn" {
                    "慢速 / 免费队列".to_string()
                } else {
                    "Slow Requests".to_string()
                },
                remaining_percent: 100,
                reset_at: None,
                reset_hint: Some("不限量".to_string()),
                tone: "ok".to_string(),
                period: Some("unlimited".to_string()),
                blocked_by_weekly: false,
            });
        }
    }

    AccountQuotaSnapshot {
        plan_tier: Some(plan_tier),
        plan_label: Some(plan_label),
        subscription_expires_at: None,
        buckets,
        source: "oauth_api".to_string(),
        fetched_at: Some(Local::now().fixed_offset()),
        error: None,
    }
}

/// 通过账号专属绑定节点拉取 Trae 用户信息与官方额度（自动按 intl/cn 切换 v1/v2 接口）
pub async fn fetch_trae_user_and_quota(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    access_token: &str,
    region: &str,
    provider_meta: &BTreeMap<String, String>,
) -> Result<(Option<String>, Option<String>, AccountQuotaSnapshot), OAuthError> {
    let norm = normalize_trae_region(Some(region));
    let origin = resolve_trae_api_origin(&norm, provider_meta);
    let auth_hdr = format!("Cloud-IDE-JWT {}", access_token.trim());
    let headers = [
        ("Authorization", auth_hdr.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
        ("User-Agent", BROWSER_UA),
    ];

    let mut email: Option<String> = None;
    let mut display_name: Option<String> = None;
    let user_url = format!("{origin}/cloudide/api/v3/trae/GetUserInfo");
    if let Ok((s, b)) =
        http_json_over_node(connector, relay, landing, iso, "POST", &user_url, &headers, Some(("application/json", "{}"))).await
    {
        if (200..300).contains(&s) {
            if let Ok(v) = serde_json::from_str::<Value>(&b) {
                let root = v.get("Result").or_else(|| v.get("data")).unwrap_or(&v);
                email = pick_str(root, &["Email", "email", "NonPlainTextEmail"]);
                display_name = pick_str(root, &["ScreenName", "Name", "nickname"]);
            }
        } else if s == 429 || s == 401 || s == 403 {
            return Err(map_http_oauth_err("Trae GetUserInfo", s, &b));
        }
    }

    let (pay_path, usage_path) = if norm == "cn" {
        (
            "/trae/api/v2/pay/ide_user_pay_status",
            "/trae/api/v2/pay/ide_user_ent_usage",
        )
    } else {
        (
            "/trae/api/v1/pay/ide_user_pay_status",
            "/trae/api/v1/pay/ide_user_ent_usage",
        )
    };
    let mut pay_val: Option<Value> = None;
    let mut usage_val: Option<Value> = None;
    let mut last_err: Option<OAuthError> = None;

    match http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        &format!("{origin}{pay_path}"),
        &headers,
        Some(("application/json", "{}")),
    )
    .await
    {
        Ok((s, b)) if (200..300).contains(&s) => pay_val = serde_json::from_str(&b).ok(),
        Ok((s, b)) => {
            let e = map_http_oauth_err("Trae pay_status", s, &b);
            if matches!(e, OAuthError::RateLimited(_) | OAuthError::Revoked(_)) {
                return Err(e);
            }
            last_err = Some(e);
        }
        Err(e) => last_err = Some(e),
    }

    match http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        &format!("{origin}{usage_path}"),
        &headers,
        Some(("application/json", "{}")),
    )
    .await
    {
        Ok((s, b)) if (200..300).contains(&s) => usage_val = serde_json::from_str(&b).ok(),
        Ok((s, b)) => {
            let e = map_http_oauth_err("Trae ent_usage", s, &b);
            if matches!(e, OAuthError::RateLimited(_) | OAuthError::Revoked(_)) {
                return Err(e);
            }
            if last_err.is_none() {
                last_err = Some(e);
            }
        }
        Err(e) => {
            if last_err.is_none() {
                last_err = Some(e);
            }
        }
    }

    if pay_val.is_none() && usage_val.is_none() && email.is_none() {
        return Err(last_err.unwrap_or_else(|| OAuthError::Protocol("Trae 配额查询失败".to_string())));
    }
    Ok((
        email,
        display_name,
        parse_trae_quota_snapshot(pay_val.as_ref(), usage_val.as_ref(), &norm),
    ))
}

/// 定位 Trae / Trae CN 的 `storage.json` 路径（`strict_region=true` 时禁止 CN 写操作回退覆盖国际版）
pub fn resolve_trae_storage_path_with_mode(
    region: &str,
    custom_home: Option<&Path>,
    strict_region: bool,
) -> Result<PathBuf, String> {
    let dir_name = if normalize_trae_region(Some(region)) == "cn" {
        "Trae CN"
    } else {
        "Trae"
    };
    if let Some(home) = custom_home {
        let win_like = home
            .join("AppData")
            .join("Roaming")
            .join(dir_name)
            .join("User")
            .join("globalStorage")
            .join("storage.json");
        if strict_region || win_like.is_file() {
            return Ok(win_like);
        }
        let fallback_trae = home
            .join("AppData")
            .join("Roaming")
            .join("Trae")
            .join("User")
            .join("globalStorage")
            .join("storage.json");
        if fallback_trae.is_file() {
            return Ok(fallback_trae);
        }
        return Ok(win_like);
    }
    #[cfg(windows)]
    if let Some(roaming) = dirs::config_dir() {
        let target = roaming
            .join(dir_name)
            .join("User")
            .join("globalStorage")
            .join("storage.json");
        if strict_region || target.is_file() || dir_name == "Trae" {
            return Ok(target);
        }
        return Ok(roaming
            .join("Trae")
            .join("User")
            .join("globalStorage")
            .join("storage.json"));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        return Ok(home
            .join("Library")
            .join("Application Support")
            .join(dir_name)
            .join("User")
            .join("globalStorage")
            .join("storage.json"));
    }
    let home = resolve_home_dir(None)?;
    Ok(home
        .join(".config")
        .join(dir_name)
        .join("User")
        .join("globalStorage")
        .join("storage.json"))
}

/// 定位 Trae / Trae CN 的 `storage.json` 路径
pub fn resolve_trae_storage_path(region: &str, custom_home: Option<&Path>) -> Result<PathBuf, String> {
    resolve_trae_storage_path_with_mode(region, custom_home, false)
}

/// 只读捕获本机 Trae / Trae CN 的 `storage.json`（解析 iCubeAuthInfo://icube.cloudide）
pub fn read_local_trae_credential(
    region_hint: Option<&str>,
    custom_home: Option<&Path>,
) -> Result<Option<LocalPlatformCredential>, String> {
    let regions: Vec<&str> = match region_hint {
        Some(r) if normalize_trae_region(Some(r)) == "cn" => vec!["cn", "intl"],
        _ => vec!["intl", "cn"],
    };
    for reg in regions {
        let p = resolve_trae_storage_path(reg, custom_home)?;
        if !p.is_file() {
            continue;
        }
        let raw = fs::read_to_string(&p).map_err(|e| format!("读取 Trae storage.json 失败: {e}"))?;
        let root: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("解析 Trae storage.json 失败: {e}"))?;
        let Some(auth_entry) = root.get(TRAE_STORAGE_AUTH_KEY) else {
            continue;
        };
        let auth_val: Value = match auth_entry {
            Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
            other => other.clone(),
        };
        let account_obj = auth_val.get("account").unwrap_or(&auth_val);
        let token = pick_str(&auth_val, &["token", "accessToken", "access_token"])
            .or_else(|| pick_str(account_obj, &["token", "accessToken", "access_token"]));
        let refresh = pick_str(&auth_val, &["refreshToken", "refresh_token"])
            .or_else(|| pick_str(account_obj, &["refreshToken", "refresh_token"]));
        if token.is_none() && refresh.is_none() {
            continue;
        }
        let detected_region = pick_str(account_obj, &["storeRegion", "loginRegion", "region"])
            .or_else(|| pick_str(&auth_val, &["storeRegion", "loginRegion", "region"]))
            .map(|r| normalize_trae_region(Some(&r)))
            .unwrap_or_else(|| reg.to_string());
        let email = pick_str(account_obj, &["email", "username", "screenName"])
            .or_else(|| pick_str(&auth_val, &["email", "username"]))
            .unwrap_or_else(|| format!("trae-{detected_region}@trae.local"));
        let display_name = pick_str(account_obj, &["screenName", "username", "name"]);
        let uid = pick_str(&auth_val, &["userId", "uid"])
            .or_else(|| pick_str(account_obj, &["userId", "uid"]));
        let exp = parse_iso_or_epoch_ts(auth_val.get("expiredAt").or_else(|| account_obj.get("expiredAt")))
            .unwrap_or(0);

        let mut meta = BTreeMap::new();
        meta.insert("region_edition".to_string(), detected_region.clone());
        meta.insert(
            "api_origin".to_string(),
            if detected_region == "cn" {
                TRAE_CN_API_ORIGIN.to_string()
            } else {
                TRAE_INTL_API_ORIGIN.to_string()
            },
        );
        if let Some(u) = uid {
            meta.insert("trae_user_id".to_string(), u);
        }

        return Ok(Some(LocalPlatformCredential {
            platform: PLATFORM_TRAE.to_string(),
            auth_mode: "oauth".to_string(),
            email,
            display_name,
            plan_tier: None,
            access_token: token,
            refresh_token: refresh,
            id_token: None,
            api_key: None,
            expiry_timestamp: exp,
            provider_meta: meta,
            extra_secrets: BTreeMap::new(),
            note: None,
        }));
    }
    Ok(None)
}

/// 原子合并写入目标 Trae 账号凭据到 storage.json（严格保留所有无关编辑器配置）
pub fn write_local_trae_credential(
    access_token: &str,
    refresh_token: Option<&str>,
    email: &str,
    region: &str,
    provider_meta: &BTreeMap<String, String>,
    custom_home: Option<&Path>,
) -> Result<Vec<String>, String> {
    let norm = normalize_trae_region(Some(region));
    let path = resolve_trae_storage_path_with_mode(&norm, custom_home, true)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建 Trae storage 目录失败: {e}"))?;
    }
    let mut root_obj = if path.is_file() {
        let raw = fs::read_to_string(&path).map_err(|e| format!("读取 Trae storage.json 失败: {e}"))?;
        serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    } else {
        serde_json::Map::new()
    };

    let store_region = if norm == "cn" { "CN" } else { "SG" };
    let uid = provider_meta
        .get("trae_user_id")
        .cloned()
        .unwrap_or_else(|| email.trim().to_string());
    let auth_payload = json!({
        "token": access_token.trim(),
        "refreshToken": refresh_token.unwrap_or("").trim(),
        "userId": uid,
        "storeRegion": store_region,
        "account": {
            "email": email.trim(),
            "username": email.trim(),
            "storeRegion": store_region,
            "loginRegion": norm,
        },
        "host": resolve_trae_api_origin(&norm, provider_meta),
    });
    let auth_str = serde_json::to_string(&auth_payload).map_err(|e| e.to_string())?;
    root_obj.insert(TRAE_STORAGE_AUTH_KEY.to_string(), Value::String(auth_str));
    root_obj.insert(
        TRAE_STORAGE_USERTAG_KEY.to_string(),
        Value::String(if norm == "cn" { "cn" } else { "row" }.to_string()),
    );
    let server_payload = json!({
        "region": store_region,
        "origin": resolve_trae_api_origin(&norm, provider_meta),
    });
    root_obj.insert(
        TRAE_STORAGE_SERVER_KEY.to_string(),
        Value::String(serde_json::to_string(&server_payload).map_err(|e| e.to_string())?),
    );

    let bytes = serde_json::to_vec_pretty(&Value::Object(root_obj)).map_err(|e| e.to_string())?;
    atomic_write_bytes(&path, &bytes)?;
    Ok(vec![path.to_string_lossy().into_owned()])
}

// ============================================================================
// 四、CodeBuddy (`codebuddy`) — 国际版 (.ai) / 国内版 (.cn) 零端口 auth/state 轮询 + 资源包配额
// ============================================================================

pub const CODEBUDDY_INTL_ORIGIN: &str = "https://www.codebuddy.ai";
pub const CODEBUDDY_CN_ORIGIN: &str = "https://www.codebuddy.cn";
pub const CODEBUDDY_API_PREFIX: &str = "/v2/plugin";
pub const CODEBUDDY_VSCDB_SECRET_KEY: &str = "planning-genie.new.accessToken";

/// 规范化 CodeBuddy 版本区域（`"cn"` 国内版 / `"intl"` 国际版）
pub fn normalize_codebuddy_region(raw: Option<&str>) -> String {
    let lower = raw.unwrap_or("").trim().to_ascii_lowercase();
    if lower == "cn" || lower == "china" || lower.contains("codebuddy.cn") {
        "cn".to_string()
    } else {
        "intl".to_string()
    }
}

pub fn resolve_codebuddy_origin(region: &str) -> &'static str {
    if normalize_codebuddy_region(Some(region)) == "cn" {
        CODEBUDDY_CN_ORIGIN
    } else {
        CODEBUDDY_INTL_ORIGIN
    }
}

#[derive(Debug, Clone)]
pub struct CodeBuddyStateSession {
    pub state: String,
    pub verification_uri: String,
    pub region: String,
}

#[derive(Debug, Clone)]
pub struct CodeBuddyTokenBundle {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expiry_timestamp: i64,
    pub domain: Option<String>,
    pub region: String,
}

#[derive(Debug, Clone)]
pub enum CodeBuddyPollOutcome {
    Pending,
    Completed(CodeBuddyTokenBundle),
    Expired(String),
}

/// 启动 CodeBuddy 零端口无回调状态轮询登录（带浏览器 UA 规避网关 10085 拒绝）
pub async fn start_codebuddy_state_login(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    region: &str,
) -> Result<CodeBuddyStateSession, OAuthError> {
    let norm = normalize_codebuddy_region(Some(region));
    let origin = resolve_codebuddy_origin(&norm);
    let url = format!("{origin}{CODEBUDDY_API_PREFIX}/auth/state?platform=ide");
    let headers = [
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
        ("User-Agent", BROWSER_UA),
        ("X-No-Authorization", "true"),
        ("X-No-User-Id", "true"),
        ("X-No-Enterprise-Id", "true"),
        ("X-No-Department-Info", "true"),
    ];
    let (status, body) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        &url,
        &headers,
        Some(("application/json", "{}")),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(map_http_oauth_err("CodeBuddy auth/state", status, &body));
    }
    let val: Value = serde_json::from_str(&body)
        .map_err(|e| OAuthError::Protocol(format!("解析 CodeBuddy auth/state 失败: {e}")))?;
    let data = val.get("data").unwrap_or(&val);
    let state = pick_str(data, &["state"])
        .ok_or_else(|| OAuthError::Protocol("CodeBuddy auth/state 响应缺少 state".to_string()))?;
    let session_id = generate_random_hex(16);
    let raw_auth_url = pick_str(data, &["authUrl", "loginUrl"])
        .filter(|u| is_allowed_https_host_suffix(u, CODEBUDDY_ALLOWED_HOSTS))
        .unwrap_or_else(|| format!("{origin}/login?state={state}"));
    let sep = if raw_auth_url.contains('?') { '&' } else { '?' };
    let verification_uri = format!("{raw_auth_url}{sep}loginSessionId={session_id}");
    Ok(CodeBuddyStateSession {
        state,
        verification_uri,
        region: norm,
    })
}

/// 单次轮询 CodeBuddy `/v2/plugin/auth/token?state=...`
pub async fn poll_codebuddy_state_token(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    region: &str,
    state: &str,
) -> Result<CodeBuddyPollOutcome, OAuthError> {
    let norm = normalize_codebuddy_region(Some(region));
    let origin = resolve_codebuddy_origin(&norm);
    let url = format!("{origin}{CODEBUDDY_API_PREFIX}/auth/token?state={}", state.trim());
    let headers = [
        ("Accept", "application/json"),
        ("User-Agent", BROWSER_UA),
        ("X-No-Authorization", "true"),
        ("X-No-User-Id", "true"),
        ("X-No-Enterprise-Id", "true"),
        ("X-No-Department-Info", "true"),
    ];
    let (status, body) =
        http_json_over_node(connector, relay, landing, iso, "GET", &url, &headers, None).await?;
    if status == 404 || status == 202 {
        return Ok(CodeBuddyPollOutcome::Pending);
    }
    if !(200..300).contains(&status) {
        return Err(map_http_oauth_err("CodeBuddy auth/token", status, &body));
    }
    let val: Value = serde_json::from_str(&body)
        .map_err(|e| OAuthError::Protocol(format!("解析 CodeBuddy auth/token 失败: {e}")))?;
    let data = val.get("data").unwrap_or(&val);
    if let Some(at) = pick_str(data, &["accessToken", "access_token"]) {
        let rt = pick_str(data, &["refreshToken", "refresh_token"]);
        let exp = parse_iso_or_epoch_ts(data.get("expiresAt").or_else(|| data.get("expires_at")))
            .or_else(|| {
                pick_f64(data, &["expiresIn", "expires_in"])
                    .map(|sec| Utc::now().timestamp() + sec as i64)
            })
            .unwrap_or_else(|| Utc::now().timestamp() + 86400);
        let domain = pick_str(data, &["domain"]);
        return Ok(CodeBuddyPollOutcome::Completed(CodeBuddyTokenBundle {
            access_token: at,
            refresh_token: rt,
            expiry_timestamp: exp,
            domain,
            region: norm,
        }));
    }
    let code = val.get("code").and_then(Value::as_i64).unwrap_or(0);
    if code == 10004 || code == 410 {
        return Ok(CodeBuddyPollOutcome::Expired("CodeBuddy 登录会话已过期".to_string()));
    }
    Ok(CodeBuddyPollOutcome::Pending)
}

/// 刷新 CodeBuddy Access Token（经由账号专属节点）
pub async fn refresh_codebuddy_access_token(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    region: &str,
    refresh_token: &str,
) -> Result<CodeBuddyTokenBundle, OAuthError> {
    let norm = normalize_codebuddy_region(Some(region));
    let origin = resolve_codebuddy_origin(&norm);
    let url = format!("{origin}{CODEBUDDY_API_PREFIX}/auth/token/refresh");
    let body = json!({ "refreshToken": refresh_token.trim() }).to_string();
    let headers = [
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
        ("User-Agent", BROWSER_UA),
        ("X-No-Authorization", "true"),
        ("X-No-User-Id", "true"),
    ];
    let (status, resp_body) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        &url,
        &headers,
        Some(("application/json", &body)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(map_http_oauth_err("CodeBuddy token/refresh", status, &resp_body));
    }
    let val: Value = serde_json::from_str(&resp_body)
        .map_err(|e| OAuthError::Protocol(format!("解析 CodeBuddy 刷新响应失败: {e}")))?;
    let data = val.get("data").unwrap_or(&val);
    let at = pick_str(data, &["accessToken", "access_token"])
        .ok_or_else(|| OAuthError::Revoked("CodeBuddy 刷新响应缺少 accessToken".to_string()))?;
    let rt = pick_str(data, &["refreshToken", "refresh_token"])
        .or_else(|| Some(refresh_token.trim().to_string()));
    let exp = parse_iso_or_epoch_ts(data.get("expiresAt").or_else(|| data.get("expires_at")))
        .unwrap_or_else(|| Utc::now().timestamp() + 86400);
    Ok(CodeBuddyTokenBundle {
        access_token: at,
        refresh_token: rt,
        expiry_timestamp: exp,
        domain: pick_str(data, &["domain"]),
        region: norm,
    })
}

/// 纯函数：解析 CodeBuddy 资源包与用量响应（基础包 / 赠品包 / 企业 TCACA 包）
pub fn parse_codebuddy_quota_snapshot(
    resource_resp: Option<&Value>,
    dosage_resp: Option<&Value>,
    enterprise_name: Option<&str>,
    region: &str,
) -> AccountQuotaSnapshot {
    let norm = normalize_codebuddy_region(Some(region));
    let items: Vec<&Value> = resource_resp
        .and_then(|v| {
            v.pointer("/data/resources")
                .or_else(|| v.pointer("/data/data/resources"))
                .or_else(|| v.pointer("/data/Response/Data/Accounts"))
                .or_else(|| v.pointer("/data/data/Response/Data/Accounts"))
                .or_else(|| v.pointer("/Response/Data/Accounts"))
                .or_else(|| v.get("resources"))
                .and_then(Value::as_array)
        })
        .map(|arr| arr.iter().collect())
        .unwrap_or_default();

    let mut buckets = Vec::new();
    let mut is_enterprise = enterprise_name.is_some_and(|s| !s.trim().is_empty());
    let mut is_pro = false;

    for (idx, item) in items.iter().take(4).enumerate() {
        let pkg_code = pick_str(item, &["PackageCode", "packageCode", "package_code"]).unwrap_or_default();
        if pkg_code.contains("enterprise") || pkg_code.contains("TCACA_code_enterprise") {
            is_enterprise = true;
        } else if pkg_code.to_ascii_lowercase().contains("pro") {
            is_pro = true;
        }
        let total = pick_f64(item, &["CycleCapacitySizePrecise", "CycleCapacitySize", "total", "Total"]).unwrap_or(0.0);
        let remain = pick_f64(
            item,
            &[
                "CycleCapacityRemainSizePrecise",
                "CycleCapacityRemainSize",
                "remain",
                "Remain",
            ],
        )
        .unwrap_or_else(|| {
            let used = pick_f64(item, &["CycleCapacityUsedSize", "used"]).unwrap_or(0.0);
            (total - used).max(0.0)
        });
        if total <= 0.0 {
            continue;
        }
        let pct = ((remain / total) * 100.0).round().clamp(0.0, 100.0) as i32;
        let end_ts = parse_iso_or_epoch_ts(item.get("PackageEndTime").or_else(|| item.get("endTime")));
        let label = pick_str(item, &["PackageName", "packageName"])
            .unwrap_or_else(|| {
                if pkg_code.contains("enterprise") {
                    "企业资源包 (TCACA)".to_string()
                } else if idx == 0 {
                    "基础资源包".to_string()
                } else {
                    "赠品 / 活动包".to_string()
                }
            });
        buckets.push(AccountQuotaBucket {
            key: format!("cb-pkg-{idx}"),
            label,
            remaining_percent: pct,
            reset_at: end_ts.and_then(|t| DateTime::from_timestamp(t, 0).map(|d| d.to_rfc3339())),
            reset_hint: format_reset_hint_opt(end_ts),
            tone: tone_for_remaining(pct).to_string(),
            period: Some("monthly".to_string()),
            blocked_by_weekly: false,
        });
    }

    if let Some(d) = dosage_resp.and_then(|v| v.get("data").or(Some(v))) {
        if let Some(msg) = pick_str(d, &["dosageNotifyZh", "dosage_notify_zh"]) {
            if buckets.len() < 2 {
                buckets.push(AccountQuotaBucket {
                    key: "cb-status".to_string(),
                    label: "用量状态".to_string(),
                    remaining_percent: 100,
                    reset_at: None,
                    reset_hint: Some(msg),
                    tone: "ok".to_string(),
                    period: Some("unlimited".to_string()),
                    blocked_by_weekly: false,
                });
            }
        }
    }

    let (plan_tier, plan_label) = if is_enterprise {
        (
            "ENTERPRISE".to_string(),
            enterprise_name
                .map(|n| format!("CodeBuddy 企业 ({n})"))
                .unwrap_or_else(|| "CodeBuddy Enterprise".to_string()),
        )
    } else if is_pro {
        (
            "PRO".to_string(),
            if norm == "cn" {
                "CodeBuddy CN Pro".to_string()
            } else {
                "CodeBuddy Pro".to_string()
            },
        )
    } else {
        (
            "FREE".to_string(),
            if norm == "cn" {
                "CodeBuddy CN".to_string()
            } else {
                "CodeBuddy".to_string()
            },
        )
    };

    AccountQuotaSnapshot {
        plan_tier: Some(plan_tier),
        plan_label: Some(plan_label),
        subscription_expires_at: None,
        buckets,
        source: "oauth_api".to_string(),
        fetched_at: Some(Local::now().fixed_offset()),
        error: None,
    }
}

/// 经由账号专属节点拉取 CodeBuddy 账号信息与资源包配额
pub async fn fetch_codebuddy_user_and_quota(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    region: &str,
    access_token: &str,
    domain: Option<&str>,
) -> Result<(Option<String>, Option<String>, Option<String>, AccountQuotaSnapshot), OAuthError> {
    let norm = normalize_codebuddy_region(Some(region));
    let origin = resolve_codebuddy_origin(&norm);
    let bearer = format!("Bearer {}", access_token.trim());
    let mut hdrs: Vec<(&str, &str)> = vec![
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
        ("User-Agent", BROWSER_UA),
    ];
    if let Some(d) = domain.filter(|s| !s.trim().is_empty()) {
        hdrs.push(("X-Domain", d));
    }

    let mut email: Option<String> = None;
    let mut nickname: Option<String> = None;
    let mut enterprise_name: Option<String> = None;

    let acc_url = format!("{origin}{CODEBUDDY_API_PREFIX}/accounts");
    if let Ok((s, b)) = http_json_over_node(connector, relay, landing, iso, "GET", &acc_url, &hdrs, None).await {
        if (200..300).contains(&s) {
            if let Ok(v) = serde_json::from_str::<Value>(&b) {
                let d = v.get("data").unwrap_or(&v);
                email = pick_str(d, &["email", "uid", "nickname"]);
                nickname = pick_str(d, &["nickname", "name"]);
                enterprise_name = pick_str(d, &["enterpriseName", "enterprise_name"]);
            }
        } else if s == 429 || s == 401 || s == 403 {
            return Err(map_http_oauth_err("CodeBuddy accounts", s, &b));
        }
    }

    let now = Utc::now();
    let end = now + chrono::Duration::days(365);
    let res_body = json!({
        "ProductCode": "p_tcaca",
        "Status": [0, 3],
        "PackageEndTimeRangeBegin": now.format("%Y-%m-%d %H:%M:%S").to_string(),
        "PackageEndTimeRangeEnd": end.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
    .to_string();
    let res_url = format!("{origin}/v2/billing/meter/get-user-resource");
    let mut res_val: Option<Value> = None;
    let mut last_err: Option<OAuthError> = None;
    match http_json_over_node(connector, relay, landing, iso, "POST", &res_url, &hdrs, Some(("application/json", &res_body))).await {
        Ok((s, b)) if (200..300).contains(&s) => res_val = serde_json::from_str(&b).ok(),
        Ok((s, b)) => {
            let e = map_http_oauth_err("CodeBuddy get-user-resource", s, &b);
            if matches!(e, OAuthError::RateLimited(_) | OAuthError::Revoked(_)) {
                return Err(e);
            }
            last_err = Some(e);
        }
        Err(e) => last_err = Some(e),
    }

    let dosage_url = format!("{origin}/v2/billing/meter/get-dosage-notify");
    let dosage_val: Option<Value> = match http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "GET",
        &dosage_url,
        &hdrs,
        None,
    )
    .await
    {
        Ok((s, b)) if (200..300).contains(&s) => serde_json::from_str(&b).ok(),
        _ => None,
    };

    if res_val.is_none() && dosage_val.is_none() && email.is_none() {
        return Err(last_err.unwrap_or_else(|| OAuthError::Protocol("CodeBuddy 配额查询失败".to_string())));
    }
    let snap = parse_codebuddy_quota_snapshot(
        res_val.as_ref(),
        dosage_val.as_ref(),
        enterprise_name.as_deref(),
        &norm,
    );
    Ok((email, nickname, enterprise_name, snap))
}

/// 定位 CodeBuddy IDE state.vscdb 路径（`strict_region=true` 时禁止 CN 写操作回退覆盖国际版）
pub fn resolve_codebuddy_vscdb_path_with_mode(
    region: &str,
    custom_home: Option<&Path>,
    strict_region: bool,
) -> Result<PathBuf, String> {
    let dir_name = if normalize_codebuddy_region(Some(region)) == "cn" {
        "CodeBuddy CN"
    } else {
        "CodeBuddy"
    };
    if let Some(home) = custom_home {
        let target = home
            .join("AppData")
            .join("Roaming")
            .join(dir_name)
            .join("User")
            .join("globalStorage")
            .join("state.vscdb");
        if strict_region || target.is_file() {
            return Ok(target);
        }
        let fallback = home
            .join("AppData")
            .join("Roaming")
            .join("CodeBuddy")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb");
        if fallback.is_file() {
            return Ok(fallback);
        }
        return Ok(target);
    }
    #[cfg(windows)]
    if let Some(roaming) = dirs::config_dir() {
        let target = roaming
            .join(dir_name)
            .join("User")
            .join("globalStorage")
            .join("state.vscdb");
        if strict_region || target.is_file() || dir_name == "CodeBuddy" {
            return Ok(target);
        }
        return Ok(roaming
            .join("CodeBuddy")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb"));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        return Ok(home
            .join("Library")
            .join("Application Support")
            .join(dir_name)
            .join("User")
            .join("globalStorage")
            .join("state.vscdb"));
    }
    let home = resolve_home_dir(None)?;
    Ok(home
        .join(".config")
        .join(dir_name)
        .join("User")
        .join("globalStorage")
        .join("state.vscdb"))
}

/// 定位 CodeBuddy IDE state.vscdb 路径
pub fn resolve_codebuddy_vscdb_path(region: &str, custom_home: Option<&Path>) -> Result<PathBuf, String> {
    resolve_codebuddy_vscdb_path_with_mode(region, custom_home, false)
}

/// 定位 CodeBuddy CLI 凭据文件 `~/.codebuddy/auth.json`
pub fn resolve_codebuddy_cli_auth_path(custom_home: Option<&Path>) -> Result<PathBuf, String> {
    Ok(resolve_home_dir(custom_home)?.join(".codebuddy").join("auth.json"))
}

/// 读取本机 CodeBuddy IDE (`state.vscdb`) 或 CLI (`~/.codebuddy/auth.json`) 凭据
pub fn read_local_codebuddy_credential(
    region_hint: Option<&str>,
    custom_home: Option<&Path>,
) -> Result<Option<LocalPlatformCredential>, String> {
    // 1. 优先读 CLI auth.json（明文 JSON，跨平台最稳定）
    let cli_path = resolve_codebuddy_cli_auth_path(custom_home)?;
    if cli_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&cli_path) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let at = pick_str(&v, &["accessToken", "access_token", "token"]);
                let rt = pick_str(&v, &["refreshToken", "refresh_token"]);
                if at.is_some() || rt.is_some() {
                    let reg = pick_str(&v, &["region", "region_edition", "domain"])
                        .map(|r| normalize_codebuddy_region(Some(&r)))
                        .unwrap_or_else(|| normalize_codebuddy_region(region_hint));
                    let email = pick_str(&v, &["email", "nickname", "uid"])
                        .unwrap_or_else(|| format!("codebuddy-{reg}@codebuddy.local"));
                    let mut meta = BTreeMap::new();
                    meta.insert("region_edition".to_string(), reg.clone());
                    if let Some(d) = pick_str(&v, &["domain"]) {
                        meta.insert("domain".to_string(), d);
                    }
                    return Ok(Some(LocalPlatformCredential {
                        platform: PLATFORM_CODEBUDDY.to_string(),
                        auth_mode: "oauth".to_string(),
                        email,
                        display_name: pick_str(&v, &["nickname", "name"]),
                        plan_tier: None,
                        access_token: at,
                        refresh_token: rt,
                        id_token: None,
                        api_key: None,
                        expiry_timestamp: parse_iso_or_epoch_ts(v.get("expiresAt")).unwrap_or(0),
                        provider_meta: meta,
                        extra_secrets: BTreeMap::new(),
                        note: None,
                    }));
                }
            }
        }
    }

    // 2. 回退读取 CodeBuddy IDE state.vscdb
    let regions = match region_hint {
        Some(r) if normalize_codebuddy_region(Some(r)) == "cn" => ["cn", "intl"],
        _ => ["intl", "cn"],
    };
    for reg in regions {
        let db_path = resolve_codebuddy_vscdb_path(reg, custom_home)?;
        if !db_path.is_file() {
            continue;
        }
        let Ok(conn) = rusqlite::Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            continue;
        };
        let raw_val: Option<String> = conn
            .query_row(
                "SELECT value FROM ItemTable WHERE key = ?1 OR key LIKE '%planning-genie.new.accessToken%' LIMIT 1",
                rusqlite::params![CODEBUDDY_VSCDB_SECRET_KEY],
                |row| {
                    let r = row.get_ref(0)?;
                    Ok(match r {
                        rusqlite::types::ValueRef::Text(b) | rusqlite::types::ValueRef::Blob(b) => {
                            String::from_utf8_lossy(b).into_owned()
                        }
                        _ => String::new(),
                    })
                },
            )
            .ok();
        if let Some(raw) = raw_val.filter(|s| !s.trim().is_empty()) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let at = pick_str(&v, &["accessToken", "access_token", "token"]);
                let rt = pick_str(&v, &["refreshToken", "refresh_token"]);
                if at.is_some() || rt.is_some() {
                    let email = pick_str(&v, &["email", "nickname", "uid"])
                        .unwrap_or_else(|| format!("codebuddy-{reg}@codebuddy.local"));
                    let mut meta = BTreeMap::new();
                    meta.insert("region_edition".to_string(), reg.to_string());
                    return Ok(Some(LocalPlatformCredential {
                        platform: PLATFORM_CODEBUDDY.to_string(),
                        auth_mode: "oauth".to_string(),
                        email,
                        display_name: pick_str(&v, &["nickname", "name"]),
                        plan_tier: None,
                        access_token: at,
                        refresh_token: rt,
                        id_token: None,
                        api_key: None,
                        expiry_timestamp: parse_iso_or_epoch_ts(v.get("expiresAt")).unwrap_or(0),
                        provider_meta: meta,
                        extra_secrets: BTreeMap::new(),
                        note: None,
                    }));
                }
            }
        }
    }

    Ok(None)
}

/// 原子同步写入 CodeBuddy CLI (`~/.codebuddy/auth.json`) 与 IDE (`state.vscdb`，存在时更新)
pub fn write_local_codebuddy_credential(
    access_token: &str,
    refresh_token: Option<&str>,
    email: &str,
    region: &str,
    expiry_timestamp: i64,
    provider_meta: &BTreeMap<String, String>,
    custom_home: Option<&Path>,
) -> Result<Vec<String>, String> {
    let norm = normalize_codebuddy_region(Some(region));
    let mut written = Vec::new();

    let session_obj = json!({
        "accessToken": access_token.trim(),
        "refreshToken": refresh_token.unwrap_or("").trim(),
        "email": email.trim(),
        "region": norm,
        "domain": provider_meta
            .get("domain")
            .cloned()
            .unwrap_or_else(|| if norm == "cn" { "codebuddy.cn".to_string() } else { "codebuddy.ai".to_string() }),
        "expiresAt": expiry_timestamp,
    });

    // 1. 原子写入 CLI ~/.codebuddy/auth.json
    let cli_path = resolve_codebuddy_cli_auth_path(custom_home)?;
    if let Some(parent) = cli_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建 ~/.codebuddy 目录失败: {e}"))?;
    }
    let bytes = serde_json::to_vec_pretty(&session_obj).map_err(|e| e.to_string())?;
    atomic_write_bytes(&cli_path, &bytes)?;
    written.push(cli_path.to_string_lossy().into_owned());

    // 2. 若本机存在同区服 CodeBuddy IDE state.vscdb，单事务同步更新（严格隔离国际版与国内版）
    let db_path = resolve_codebuddy_vscdb_path_with_mode(&norm, custom_home, true)?;
    if db_path.is_file() {
        let mut conn = rusqlite::Connection::open(&db_path)
            .map_err(|e| format!("打开 CodeBuddy state.vscdb 失败（请确认已关闭 CodeBuddy.exe）: {e}"))?;
        let _ = conn.busy_timeout(std::time::Duration::from_secs(3));
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| format!("开启 CodeBuddy SQLite 事务失败: {e}"))?;
        let encoded = serde_json::to_string(&session_obj).map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR REPLACE INTO ItemTable (key, value) VALUES (?1, ?2)",
            rusqlite::params![CODEBUDDY_VSCDB_SECRET_KEY, encoded],
        )
        .map_err(|e| format!("写入 CodeBuddy state.vscdb 失败: {e}"))?;
        tx.commit()
            .map_err(|e| format!("提交 CodeBuddy SQLite 事务失败: {e}"))?;
        written.push(db_path.to_string_lossy().into_owned());
    }

    Ok(written)
}

// ============================================================================
// 单元测试（全部在独立 tempdir 隔离验证，绝不触碰真实本机 IDE / 凭据管理器）
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs1::DecodeRsaPublicKey;

    #[test]
    fn windsurf_vscdb_roundtrip_and_quota_parser() {
        let tmp = tempfile::tempdir().unwrap();
        let db = resolve_windsurf_vscdb_path(Some(tmp.path())).unwrap();
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO ItemTable (key, value) VALUES ('windsurfAuthStatus', '{\"customFlag\":true}')",
                [],
            )
            .unwrap();
        }
        write_local_windsurf_credential(
            "sk-ws-01-test-key",
            "dev.ws@gmail.com",
            Some("WS Dev"),
            Some("https://server.self-serve.windsurf.com"),
            Some(tmp.path()),
        )
        .unwrap();

        let cred = read_local_windsurf_credential(Some(tmp.path()))
            .unwrap()
            .expect("read windsurf cred");
        assert_eq!(cred.email, "dev.ws@gmail.com");
        assert_eq!(cred.access_token.as_deref(), Some("sk-ws-01-test-key"));
        assert_eq!(
            cred.extra_secrets.get("windsurf_api_key").map(String::as_str),
            Some("sk-ws-01-test-key")
        );

        let plan_json = json!({
            "planStatus": {
                "availablePromptCredits": 420,
                "usedPromptCredits": 80,
                "availableFlowCredits": 1365,
                "usedFlowCredits": 135,
                "planEnd": "2030-01-01T00:00:00Z"
            },
            "planInfo": {
                "planName": "Windsurf Pro",
                "monthlyPromptCredits": 500,
                "monthlyFlowCredits": 1500
            }
        });
        let user_json = json!({
            "userStatus": { "email": "dev.ws@gmail.com", "name": "WS Dev" }
        });
        let (email, name, snap) = parse_windsurf_quota_snapshot(Some(&plan_json), Some(&user_json));
        assert_eq!(email.as_deref(), Some("dev.ws@gmail.com"));
        assert_eq!(name.as_deref(), Some("WS Dev"));
        assert_eq!(snap.plan_tier.as_deref(), Some("PRO"));
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].remaining_percent, 84);
        assert_eq!(snap.buckets[1].remaining_percent, 91);
    }

    #[test]
    fn zed_rsa_oaep_handshake_keychain_isolation_and_quota_parser() {
        let kp = generate_zed_rsa_keypair().expect("rsa keypair");
        let url = build_zed_native_signin_url(54319, &kp.public_key_der_b64);
        assert!(url.contains("native_app_port=54319"));
        assert!(url.contains("native_app_public_key="));

        // 使用对应公钥进行 OAEP-SHA256 加密，验证解密闭环
        let pub_der = URL_SAFE_NO_PAD.decode(&kp.public_key_der_b64).unwrap();
        let pub_key = RsaPublicKey::from_pkcs1_der(&pub_der).unwrap();
        let secret_token = "zed_live_secret_token_9988";
        let encrypted = pub_key
            .encrypt(&mut rand::thread_rng(), Oaep::new::<Sha256>(), secret_token.as_bytes())
            .unwrap();
        let enc_b64 = URL_SAFE_NO_PAD.encode(&encrypted);

        let cb_url = format!("http://127.0.0.1:54319/?user_id=88421&access_token={enc_b64}");
        let (uid, raw_enc) = parse_zed_oauth_callback(&cb_url).unwrap();
        assert_eq!(uid, "88421");
        let decrypted = decrypt_zed_access_token(&kp.private_key_der_b64, &raw_enc).unwrap();
        assert_eq!(decrypted, secret_token);

        // 隔离凭据读写（不碰系统真实凭据管理器）
        let tmp = tempfile::tempdir().unwrap();
        write_local_zed_credential("88421", secret_token, Some(tmp.path())).unwrap();
        let cred = read_local_zed_credential(Some(tmp.path())).unwrap().unwrap();
        assert_eq!(cred.provider_meta.get("zed_user_id").map(String::as_str), Some("88421"));
        assert_eq!(cred.access_token.as_deref(), Some(secret_token));

        let user_raw = json!({
            "user": { "github_login": "heyo-rust", "name": "Heyo" },
            "plan": "zed_pro",
            "usage": {
                "model_requests": { "used": 110, "limit": 500 },
                "edit_predictions": { "limit": "unlimited" }
            }
        });
        let (login, _, snap) = parse_zed_user_and_quota(&user_raw, "88421");
        assert_eq!(login, "heyo-rust");
        assert_eq!(snap.plan_tier.as_deref(), Some("ZED PRO"));
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].remaining_percent, 78);
        assert_eq!(snap.buckets[1].period.as_deref(), Some("unlimited"));
    }

    #[test]
    fn trae_storage_merge_preserves_other_keys_and_cn_intl_quota_parser() {
        let tmp = tempfile::tempdir().unwrap();
        let storage_path = resolve_trae_storage_path("intl", Some(tmp.path())).unwrap();
        fs::create_dir_all(storage_path.parent().unwrap()).unwrap();
        fs::write(&storage_path, r#"{"telemetry.machineId":"keep-me-123"}"#).unwrap();

        let mut meta = BTreeMap::new();
        meta.insert("trae_user_id".to_string(), "uid_trae_01".to_string());
        write_local_trae_credential(
            "jwt_trae_access",
            Some("rt_trae_refresh"),
            "builder.sg@gmail.com",
            "intl",
            &meta,
            Some(tmp.path()),
        )
        .unwrap();

        let raw_after = fs::read_to_string(&storage_path).unwrap();
        assert!(raw_after.contains("keep-me-123"));
        let cred = read_local_trae_credential(Some("intl"), Some(tmp.path()))
            .unwrap()
            .expect("trae cred");
        assert_eq!(cred.email, "builder.sg@gmail.com");
        assert_eq!(cred.access_token.as_deref(), Some("jwt_trae_access"));
        assert_eq!(
            cred.provider_meta.get("region_edition").map(String::as_str),
            Some("intl")
        );

        let pay = json!({ "Result": { "is_pro": true } });
        let usage = json!({ "Result": { "fast_request_limit": 600, "fast_request_used": 156, "extra_quota": 100, "extra_used": 0 } });
        let snap = parse_trae_quota_snapshot(Some(&pay), Some(&usage), "intl");
        assert_eq!(snap.plan_tier.as_deref(), Some("PRO"));
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].remaining_percent, 74);
        assert_eq!(snap.buckets[1].remaining_percent, 100);

        let cn_snap = parse_trae_quota_snapshot(Some(&pay), Some(&usage), "cn");
        assert_eq!(cn_snap.plan_tier.as_deref(), Some("CN PRO"));
    }

    #[test]
    fn codebuddy_vscdb_and_cli_roundtrip_and_resource_quota_parser() {
        let tmp = tempfile::tempdir().unwrap();
        let db = resolve_codebuddy_vscdb_path("cn", Some(tmp.path())).unwrap();
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)",
                [],
            )
            .unwrap();
        }
        let meta = BTreeMap::new();
        let written = write_local_codebuddy_credential(
            "cb_access_01",
            Some("cb_refresh_01"),
            "corp.member@qq.com",
            "cn",
            1_893_456_000,
            &meta,
            Some(tmp.path()),
        )
        .unwrap();
        assert_eq!(written.len(), 2);

        let cred = read_local_codebuddy_credential(Some("cn"), Some(tmp.path()))
            .unwrap()
            .expect("codebuddy cred");
        assert_eq!(cred.email, "corp.member@qq.com");
        assert_eq!(cred.access_token.as_deref(), Some("cb_access_01"));
        assert_eq!(
            cred.provider_meta.get("region_edition").map(String::as_str),
            Some("cn")
        );

        let res = json!({
            "data": {
                "resources": [
                    {
                        "PackageCode": "TCACA_code_enterprise",
                        "PackageName": "企业资源包 (TCACA)",
                        "CycleCapacitySizePrecise": 5000,
                        "CycleCapacityRemainSizePrecise": 4700
                    }
                ]
            }
        });
        let dosage = json!({ "data": { "dosageNotifyZh": "配额充足" } });
        let snap = parse_codebuddy_quota_snapshot(Some(&res), Some(&dosage), Some("研发中心"), "cn");
        assert_eq!(snap.plan_tier.as_deref(), Some("ENTERPRISE"));
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].remaining_percent, 94);
        assert_eq!(snap.buckets[1].period.as_deref(), Some("unlimited"));
    }
}
