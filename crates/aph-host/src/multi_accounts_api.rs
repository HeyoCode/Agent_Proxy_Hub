//! 多应用账号管理统一 REST API 与后台定时配额刷新（Phase 1：Codex / ChatGPT + Claude Code + Gemini CLI，并兼容 Antigravity）
//! - 统一路由前缀：`/api/accounts/platforms` 与 `/api/accounts/{platform}/...`
//! - 换码、Device Code 轮询、Refresh 续期与官方配额查询全部经由该账号的 `bound_node_id` 物理网卡直绑隔离发出

use crate::accounts_api::{
    best_effort_fetch_agy_quota, exchange_code_auto_match_with_cache,
    refresh_token_auto_match_with_cache, resolve_gemini_cli_oauth_candidates,
    resolve_route_for_seat, upsert_account_locked,
};
use crate::coordinator::{build_effective_seats, HubCoordinator, OAuthSessionRecord};
use crate::requests::*;
use crate::server::open_url_in_default_browser;
use aph_apps::{
    build_claude_oauth_authorize_url, build_cli_profile_env_vars, build_codex_oauth_authorize_url,
    build_gemini_cli_oauth_authorize_url, build_windsurf_oauth_authorize_url,
    build_zed_native_signin_url, capture_local_cli_env_credential, decode_jwt_aud_unverified,
    decode_jwt_email_unverified,
    decrypt_zed_access_token, exchange_claude_auth_code, exchange_codex_auth_code,
    exchange_trae_oauth_code_over_node, extract_codex_jwt_claims,
    fetch_claude_plan_and_quota_checked, fetch_codebuddy_user_and_quota,
    fetch_codex_plan_and_quota_checked, fetch_copilot_user_and_quota, fetch_cursor_plan_and_quota,
    fetch_google_userinfo, fetch_kiro_plan_and_quota, fetch_trae_user_and_quota,
    fetch_windsurf_plan_and_quota, fetch_zed_user_and_quota, generate_pkce_pair,
    generate_zed_rsa_keypair, is_generic_cli_api_key_platform, list_phase1_platform_capabilities,
    normalize_codebuddy_region, normalize_kiro_region, normalize_platform_id,
    normalize_totp_secret, normalize_trae_region, parse_manual_oauth_callback,
    parse_platform_import_batch, parse_windsurf_oauth_callback, parse_zed_oauth_callback,
    platform_display_name, platform_primary_seat_id, poll_codebuddy_state_token,
    poll_codex_device_auth, poll_copilot_device_auth, poll_cursor_deep_control_login,
    poll_kiro_oidc_device_token, prepare_isolated_gemini_cli_home, prepare_isolated_vscode_profile,
    probe_api_key_endpoint, read_local_claude_credential, read_local_codebuddy_credential,
    read_local_codex_credential, read_local_copilot_credential, read_local_cursor_credential,
    read_local_gemini_cli_credential, read_local_kiro_credential, read_local_trae_credential,
    read_local_windsurf_credential, read_local_zed_credential, refresh_claude_access_token,
    refresh_codebuddy_access_token, refresh_codex_access_token, refresh_kiro_access_token,
    register_kiro_oidc_client, register_windsurf_user_over_node, sha1_hex_lower,
    start_codebuddy_state_login, start_codex_device_auth, start_copilot_device_auth,
    start_cursor_deep_control_login, start_kiro_oidc_device_auth, start_trae_oauth_over_node,
    validate_custom_api_base_url, write_local_claude_credential, write_local_codebuddy_credential,
    write_local_codex_credential, write_local_copilot_credential, write_local_cursor_credential,
    write_local_gemini_cli_credential, write_local_kiro_credential, write_local_trae_credential,
    write_local_windsurf_credential, write_local_zed_credential,
    CodeBuddyPollOutcome, CodexDevicePollOutcome, CopilotDevicePollOutcome, CursorPollOutcome,
    KiroDevicePollOutcome, OAuthError, CODEX_DEVICE_REDIRECT_URI, CODEX_OAUTH_CALLBACK_PORT,
    COPILOT_DEVICE_CLIENT_ID, KIRO_BUILDER_ID_START_URL, PLATFORM_ANTIGRAVITY, PLATFORM_CLAUDE,
    PLATFORM_CODEBUDDY, PLATFORM_CODEX, PLATFORM_COPILOT, PLATFORM_CURSOR, PLATFORM_GEMINI_CLI,
    PLATFORM_KIRO, PLATFORM_TRAE, PLATFORM_WINDSURF, PLATFORM_ZED,
};
use aph_core::{
    new_short_hex, utc_now_fixed, AccountQuotaSnapshot, HubEventLogger,
    IsolationSettings, ManagedAccount, ProxyNode, SeatQuotaRule,
};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use chrono::{Local, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

type ApiResult = (StatusCode, Json<Value>);

// ==================== 分平台 429 指数退避状态表（10m → 20m → 40m → 60m） ====================

fn platform_backoff_map() -> &'static Mutex<HashMap<String, (u32, i64)>> {
    static MAP: OnceLock<Mutex<HashMap<String, (u32, i64)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 查询某平台当前 429 退避剩余冷却秒数（0 表示无冷却）
pub fn platform_rate_limit_cooldown_secs(platform: &str) -> i64 {
    let norm = normalize_platform_id(platform).unwrap_or(platform);
    let now = Utc::now().timestamp();
    if let Ok(guard) = platform_backoff_map().lock() {
        if let Some(&(_, until_ts)) = guard.get(norm) {
            return (until_ts - now).max(0);
        }
    }
    0
}

/// 记录某平台触发 HTTP 429，按 10m → 20m → 40m → 60m 指数退避并返回本次冷却分钟数
pub fn record_platform_rate_limit_429(platform: &str) -> i64 {
    let norm = normalize_platform_id(platform).unwrap_or(platform);
    let now = Utc::now().timestamp();
    let mut wait_mins = 10i64;
    if let Ok(mut guard) = platform_backoff_map().lock() {
        let entry = guard.entry(norm.to_string()).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(1);
        wait_mins = (10i64 * (1i64 << (entry.0 - 1).min(3))).min(60);
        entry.1 = now + wait_mins * 60;
    }
    HubEventLogger::default_logger().warn(
        "ACCOUNT",
        format!(
            "{} 触发上游 429 限流，已对该平台启动指数退避冷却 ({wait_mins} 分钟)，不影响其他平台刷新",
            platform_display_name(norm)
        ),
    );
    wait_mins
}

/// 平台成功拉取配额后清零 429 连续退避计数
pub fn clear_platform_rate_limit(platform: &str) {
    let norm = normalize_platform_id(platform).unwrap_or(platform);
    if let Ok(mut guard) = platform_backoff_map().lock() {
        guard.remove(norm);
    }
}

fn ok_json<T: serde::Serialize>(v: T) -> ApiResult {
    (
        StatusCode::OK,
        Json(serde_json::to_value(v).unwrap_or_else(|_| json!({}))),
    )
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> ApiResult {
    (status, Json(json!({ "message": msg.into() })))
}

fn require_platform(raw: &str) -> Result<&'static str, ApiResult> {
    normalize_platform_id(raw).ok_or_else(|| {
        err_json(
            StatusCode::BAD_REQUEST,
            format!("暂不支持该账号管理平台: {raw}（当前支持全部 20 个已接入 AI 平台及通用 CLI API Key 席位）"),
        )
    })
}

struct QuotaFetchDetail {
    quota: Option<AccountQuotaSnapshot>,
    email: Option<String>,
    display_name: Option<String>,
    github_login: Option<String>,
    banned: bool,
    ban_reason: Option<String>,
}

async fn fetch_platform_quota_detailed(
    coord: &HubCoordinator,
    platform: &str,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    access_token: Option<&str>,
    meta: &BTreeMap<String, String>,
) -> Result<QuotaFetchDetail, OAuthError> {
    let empty = QuotaFetchDetail {
        quota: None,
        email: None,
        display_name: None,
        github_login: None,
        banned: false,
        ban_reason: None,
    };
    if coord
        .oauth_endpoint_override
        .lock()
        .ok()
        .is_some_and(|g| g.is_some())
    {
        return Ok(empty);
    }
    let Some(tok) = access_token.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(empty);
    };
    let res = match platform {
        PLATFORM_CODEX => {
            let aid = meta.get("chatgpt_account_id").map(String::as_str);
            match tokio::time::timeout(
                Duration::from_secs(8),
                fetch_codex_plan_and_quota_checked(&coord.connector, relay, landing, iso, tok, aid),
            )
            .await
            {
                Ok(Ok(q)) => Ok(QuotaFetchDetail { quota: q, ..empty }),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(OAuthError::Network("Codex 官方配额查询超时".to_string())),
            }
        }
        PLATFORM_CLAUDE => match tokio::time::timeout(
            Duration::from_secs(8),
            fetch_claude_plan_and_quota_checked(&coord.connector, relay, landing, iso, tok),
        )
        .await
        {
            Ok(Ok(q)) => Ok(QuotaFetchDetail { quota: q, ..empty }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(OAuthError::Network("Claude 官方配额查询超时".to_string())),
        },
        PLATFORM_GEMINI_CLI | PLATFORM_ANTIGRAVITY => {
            let q = best_effort_fetch_agy_quota(coord, relay, landing, iso, Some(tok)).await;
            Ok(QuotaFetchDetail { quota: q, ..empty })
        }
        PLATFORM_CURSOR => match tokio::time::timeout(
            Duration::from_secs(10),
            fetch_cursor_plan_and_quota(&coord.connector, relay, landing, iso, tok, None, None),
        )
        .await
        {
            Ok(Ok(q)) => Ok(QuotaFetchDetail { quota: q, ..empty }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(OAuthError::Network("Cursor 官方配额查询超时".to_string())),
        },
        PLATFORM_COPILOT => match tokio::time::timeout(
            Duration::from_secs(10),
            fetch_copilot_user_and_quota(&coord.connector, relay, landing, iso, tok, None),
        )
        .await
        {
            Ok(Ok(info)) => Ok(QuotaFetchDetail {
                quota: info.quota,
                email: info.email.or_else(|| info.login.as_ref().map(|l| format!("{l}@github.com"))),
                display_name: info.display_name.or_else(|| info.login.clone()),
                github_login: info.login,
                banned: false,
                ban_reason: None,
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(OAuthError::Network("Copilot 官方配额查询超时".to_string())),
        },
        PLATFORM_KIRO => {
            let reg = meta.get("idc_region").map(String::as_str);
            let arn = meta.get("profile_arn").map(String::as_str);
            match tokio::time::timeout(
                Duration::from_secs(10),
                fetch_kiro_plan_and_quota(&coord.connector, relay, landing, iso, tok, reg, arn, None),
            )
            .await
            {
                Ok(Ok(k)) => Ok(QuotaFetchDetail {
                    quota: k.quota,
                    email: k.email,
                    display_name: None,
                    github_login: None,
                    banned: k.banned,
                    ban_reason: k.ban_reason,
                }),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(OAuthError::Network("Kiro 官方用量查询超时".to_string())),
            }
        }
        PLATFORM_WINDSURF => {
            let srv = meta.get("api_server_url").map(String::as_str);
            match tokio::time::timeout(
                Duration::from_secs(10),
                fetch_windsurf_plan_and_quota(&coord.connector, relay, landing, iso, tok, srv),
            )
            .await
            {
                Ok(Ok((em, dn, q))) => Ok(QuotaFetchDetail {
                    quota: Some(q),
                    email: em,
                    display_name: dn,
                    ..empty
                }),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(OAuthError::Network("Windsurf 官方配额查询超时".to_string())),
            }
        }
        PLATFORM_ZED => {
            let uid = meta.get("zed_user_id").map(String::as_str).unwrap_or("");
            if uid.is_empty() {
                Ok(empty)
            } else {
                match tokio::time::timeout(
                    Duration::from_secs(10),
                    fetch_zed_user_and_quota(&coord.connector, relay, landing, iso, uid, tok),
                )
                .await
                {
                    Ok(Ok((login, dn, q))) => Ok(QuotaFetchDetail {
                        quota: Some(q),
                        email: Some(login),
                        display_name: dn,
                        ..empty
                    }),
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(OAuthError::Network("Zed 官方用量查询超时".to_string())),
                }
            }
        }
        PLATFORM_TRAE => {
            let reg = normalize_trae_region(meta.get("region_edition").map(String::as_str));
            match tokio::time::timeout(
                Duration::from_secs(10),
                fetch_trae_user_and_quota(&coord.connector, relay, landing, iso, tok, &reg, meta),
            )
            .await
            {
                Ok(Ok((em, dn, q))) => Ok(QuotaFetchDetail {
                    quota: Some(q),
                    email: em,
                    display_name: dn,
                    ..empty
                }),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(OAuthError::Network("Trae 官方配额查询超时".to_string())),
            }
        }
        PLATFORM_CODEBUDDY => {
            let reg = normalize_codebuddy_region(meta.get("region_edition").map(String::as_str));
            let dom = meta.get("domain").map(String::as_str);
            match tokio::time::timeout(
                Duration::from_secs(10),
                fetch_codebuddy_user_and_quota(&coord.connector, relay, landing, iso, &reg, tok, dom),
            )
            .await
            {
                Ok(Ok((em, dn, _ent, q))) => Ok(QuotaFetchDetail {
                    quota: Some(q),
                    email: em,
                    display_name: dn,
                    ..empty
                }),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(OAuthError::Network("CodeBuddy 官方配额查询超时".to_string())),
            }
        }
        _ => Ok(empty),
    };

    match &res {
        Ok(d) if d.quota.is_some() => clear_platform_rate_limit(platform),
        Err(OAuthError::RateLimited(_)) => {
            let _ = record_platform_rate_limit_429(platform);
        }
        _ => {}
    }
    res
}

pub(crate) async fn best_effort_fetch_platform_quota(
    coord: &HubCoordinator,
    platform: &str,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    access_token: Option<&str>,
    meta: &BTreeMap<String, String>,
) -> Option<AccountQuotaSnapshot> {
    fetch_platform_quota_detailed(coord, platform, relay, landing, iso, access_token, meta)
        .await
        .ok()
        .and_then(|d| d.quota)
}

// ==================== 1. 平台列表与单平台账号池查询 ====================

pub async fn api_list_platforms(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let caps = list_phase1_platform_capabilities();
    let pools = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        coord.build_all_platform_pools(&d)
    };
    ok_json(json!({
        "platforms": caps,
        "pools": pools,
    }))
}

pub async fn api_list_platform_accounts(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(raw_platform): AxumPath<String>,
) -> ApiResult {
    let platform = match require_platform(&raw_platform) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if platform == PLATFORM_ANTIGRAVITY {
        return crate::accounts_api::api_list_agy_accounts(State(coord)).await;
    }
    let summary = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        coord.build_platform_pool_summary(&d, platform)
    };
    ok_json(summary)
}

// ==================== 2. 一键捕获本机当前激活账号 ====================

pub async fn api_capture_local_platform_account(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(raw_platform): AxumPath<String>,
) -> ApiResult {
    let platform = match require_platform(&raw_platform) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if platform == PLATFORM_ANTIGRAVITY {
        return crate::accounts_api::api_import_local_agy_account(State(coord)).await;
    }

    let read_keyring = coord.custom_user_home.is_none();
    let local_res = match platform {
        PLATFORM_CODEX => read_local_codex_credential(coord.custom_user_home.as_deref()),
        PLATFORM_CLAUDE => read_local_claude_credential(coord.custom_user_home.as_deref(), read_keyring),
        PLATFORM_GEMINI_CLI => read_local_gemini_cli_credential(coord.custom_user_home.as_deref()),
        PLATFORM_CURSOR => read_local_cursor_credential(coord.custom_user_home.as_deref()),
        PLATFORM_COPILOT => read_local_copilot_credential(coord.custom_user_home.as_deref()),
        PLATFORM_KIRO => read_local_kiro_credential(coord.custom_user_home.as_deref()),
        PLATFORM_WINDSURF => read_local_windsurf_credential(coord.custom_user_home.as_deref()),
        PLATFORM_ZED => read_local_zed_credential(coord.custom_user_home.as_deref()),
        PLATFORM_TRAE => read_local_trae_credential(None, coord.custom_user_home.as_deref()),
        PLATFORM_CODEBUDDY => read_local_codebuddy_credential(None, coord.custom_user_home.as_deref()),
        p if is_generic_cli_api_key_platform(p) => capture_local_cli_env_credential(p, None),
        _ => Ok(None),
    };
    let cred = match local_res {
        Ok(Some(c)) => c,
        Ok(None) => {
            return err_json(
                StatusCode::NOT_FOUND,
                format!(
                    "未在本机检测到已登录的 {} 本地凭据，请先登录或使用 OAuth / API Key 方式添加。",
                    platform_display_name(platform)
                ),
            );
        }
        Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
    };

    let seat_id = platform_primary_seat_id(platform);
    let default_node_id = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(seat_id))
            .and_then(|s| s.bound_node_id.clone())
    };

    let mut cred = cred;
    let quota_snap = if cred.auth_mode != "api_key" {
        if let Ok((landing, relay, iso)) =
            resolve_route_for_seat(&coord, seat_id, default_node_id.as_deref())
        {
            let now_ts = Utc::now().timestamp();
            let needs_refresh = cred
                .access_token
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
                || (cred.expiry_timestamp > 0 && cred.expiry_timestamp <= now_ts + 120);
            let mut refreshed_once = false;

            if needs_refresh {
                if let Some(rt) = cred.refresh_token.clone().filter(|s| !s.trim().is_empty()) {
                    match platform {
                        PLATFORM_CODEX => {
                            if let Ok(tok) = refresh_codex_access_token(
                                &coord.connector,
                                relay.as_ref(),
                                &landing,
                                &iso,
                                &rt,
                                None,
                            )
                            .await
                            {
                                refreshed_once = true;
                                cred.access_token = Some(tok.access_token.clone());
                                if tok.refresh_token.is_some() {
                                    cred.refresh_token = tok.refresh_token;
                                }
                                if tok.id_token.is_some() {
                                    cred.id_token = tok.id_token.clone();
                                }
                                cred.expiry_timestamp = Utc::now().timestamp() + tok.expires_in;
                                let claims = extract_codex_jwt_claims(
                                    cred.id_token.as_deref(),
                                    Some(&tok.access_token),
                                );
                                if let Some(e) = claims.email {
                                    cred.email = e;
                                }
                                if claims.name.is_some() {
                                    cred.display_name = claims.name;
                                }
                                if let Some(a) = claims.chatgpt_account_id {
                                    cred.provider_meta.insert("chatgpt_account_id".to_string(), a);
                                }
                                if let Some(until) = claims.subscription_active_until {
                                    cred.provider_meta.insert("subscription_active_until".to_string(), until);
                                }
                                if claims.plan_type.is_some() {
                                    cred.plan_tier = claims.plan_type;
                                }
                            }
                        }
                        PLATFORM_CLAUDE => {
                            if let Ok((tok, em, org)) = refresh_claude_access_token(
                                &coord.connector,
                                relay.as_ref(),
                                &landing,
                                &iso,
                                &rt,
                                None,
                            )
                            .await
                            {
                                refreshed_once = true;
                                cred.access_token = Some(tok.access_token);
                                if tok.refresh_token.is_some() {
                                    cred.refresh_token = tok.refresh_token;
                                }
                                cred.expiry_timestamp = Utc::now().timestamp() + tok.expires_in;
                                if let Some(e) = em {
                                    cred.email = e;
                                }
                                if let Some(o) = org {
                                    cred.provider_meta.insert("org_uuid".to_string(), o);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }

            let mut snap = best_effort_fetch_platform_quota(
                &coord,
                platform,
                relay.as_ref(),
                &landing,
                &iso,
                cred.access_token.as_deref(),
                &cred.provider_meta,
            )
            .await;

            // 若未到期但远端仍拒登，补做一次续期重试配额
            if snap.is_none() && !refreshed_once {
                if let Some(rt) = cred.refresh_token.clone().filter(|s| !s.trim().is_empty()) {
                    let refreshed_at = match platform {
                        PLATFORM_CODEX => refresh_codex_access_token(
                            &coord.connector,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            &rt,
                            None,
                        )
                        .await
                        .ok()
                        .map(|tok| {
                            cred.expiry_timestamp = Utc::now().timestamp() + tok.expires_in;
                            if tok.refresh_token.is_some() {
                                cred.refresh_token = tok.refresh_token;
                            }
                            if tok.id_token.is_some() {
                                cred.id_token = tok.id_token;
                            }
                            tok.access_token
                        }),
                        PLATFORM_CLAUDE => refresh_claude_access_token(
                            &coord.connector,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            &rt,
                            None,
                        )
                        .await
                        .ok()
                        .map(|(tok, em, org)| {
                            cred.expiry_timestamp = Utc::now().timestamp() + tok.expires_in;
                            if tok.refresh_token.is_some() {
                                cred.refresh_token = tok.refresh_token;
                            }
                            if let Some(e) = em {
                                cred.email = e;
                            }
                            if let Some(o) = org {
                                cred.provider_meta.insert("org_uuid".to_string(), o);
                            }
                            tok.access_token
                        }),
                        _ => None,
                    };
                    if let Some(at) = refreshed_at {
                        cred.access_token = Some(at);
                        snap = best_effort_fetch_platform_quota(
                            &coord,
                            platform,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            cred.access_token.as_deref(),
                            &cred.provider_meta,
                        )
                        .await;
                    }
                }
            }
            snap
        } else {
            None
        }
    } else {
        None
    };

    let mut incoming = ManagedAccount {
        id: format!("acct_{}", new_short_hex(8)),
        platform: platform.to_string(),
        email: cred.email.clone(),
        display_name: cred.display_name,
        label: Some("本机捕获账号".to_string()),
        source: "local".to_string(),
        auth_mode: cred.auth_mode,
        provider_meta: cred.provider_meta,
        plan_tier: quota_snap
            .as_ref()
            .and_then(|q| q.plan_tier.clone())
            .or(cred.plan_tier),
        quota: quota_snap,
        refresh_token: cred.refresh_token,
        access_token: cred.access_token,
        id_token: cred.id_token,
        expiry_timestamp: cred.expiry_timestamp,
        bound_node_id: default_node_id,
        status: "valid".to_string(),
        last_refreshed_at: Some(Local::now().fixed_offset()),
        ..ManagedAccount::default()
    };
    if let Some(key) = cred.api_key {
        incoming.set_api_key_secret(Some(key));
    }
    for (k, v) in cred.extra_secrets {
        incoming.set_extra_secret_field(&k, Some(v));
    }

    let (saved, pool) = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if is_generic_cli_api_key_platform(platform) {
            let has_active = d.accounts.iter().any(|a| {
                normalize_platform_id(&a.platform) == Some(platform)
                    && a.provider_meta
                        .get("active_profile")
                        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
            });
            if !has_active {
                incoming
                    .provider_meta
                    .insert("active_profile".to_string(), "true".to_string());
            }
        }
        let s = upsert_account_locked(&mut d.accounts, incoming);
        let _ = coord.store.save(&d);
        coord.invalidate_local_cred_cache();
        let p = coord.build_platform_pool_summary(&d, platform);
        (s, p)
    };
    coord.bump_revision();
    HubEventLogger::default_logger().info(
        "ACCOUNT",
        format!(
            "已捕获本机 {} 账号 ({}) 并加密归档至多应用账号池",
            platform_display_name(platform),
            saved.email
        ),
    );
    let dto = pool
        .accounts
        .iter()
        .find(|a| a.id == saved.id)
        .cloned()
        .unwrap_or_else(|| saved.to_public_dto(Some(&saved.email), saved.refresh_token.as_deref()));
    ok_json(json!({
        "ok": true,
        "account": dto,
        "accounts": pool.accounts,
    }))
}

// ==================== 3. 添加 API Key / 自定义中转档案 ====================

pub async fn api_add_platform_api_key(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(raw_platform): AxumPath<String>,
    Json(req): Json<AccountAddApiKeyRequest>,
) -> ApiResult {
    let platform = match require_platform(&raw_platform) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let key = req.api_key.trim();
    if key.is_empty() {
        return err_json(StatusCode::BAD_REQUEST, "API Key 不能为空");
    }
    let suffix: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let display_email = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{} API Key (…{suffix})", platform_display_name(platform)));

    let mut meta = BTreeMap::new();
    if let Some(base) = req
        .api_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match validate_custom_api_base_url(base) {
            Ok(norm) => {
                meta.insert("api_base_url".to_string(), norm);
            }
            Err(msg) => return err_json(StatusCode::BAD_REQUEST, msg),
        }
    }
    if let Some(model) = req
        .model_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        meta.insert("model_override".to_string(), model.to_string());
    }
    if platform == PLATFORM_CLAUDE {
        if let Some(auth_env) = req
            .claude_auth_env
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if auth_env.eq_ignore_ascii_case("ANTHROPIC_AUTH_TOKEN") {
                meta.insert(
                    "claude_auth_env".to_string(),
                    "ANTHROPIC_AUTH_TOKEN".to_string(),
                );
            } else if auth_env.eq_ignore_ascii_case("ANTHROPIC_API_KEY") {
                meta.insert(
                    "claude_auth_env".to_string(),
                    "ANTHROPIC_API_KEY".to_string(),
                );
            } else {
                return err_json(
                    StatusCode::BAD_REQUEST,
                    "无效的 Claude 鉴权变量名，仅支持 ANTHROPIC_API_KEY 或 ANTHROPIC_AUTH_TOKEN",
                );
            }
        }
    }

    let mut incoming = ManagedAccount {
        id: format!("acct_{}", new_short_hex(8)),
        platform: platform.to_string(),
        email: display_email,
        label: req
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        source: "api_key".to_string(),
        auth_mode: "api_key".to_string(),
        provider_meta: meta,
        plan_tier: Some("API KEY".to_string()),
        bound_node_id: req
            .bound_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        status: "valid".to_string(),
        last_refreshed_at: Some(Local::now().fixed_offset()),
        ..ManagedAccount::default()
    };
    incoming.set_api_key_secret(Some(key.to_string()));

    let (saved, pool) = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if is_generic_cli_api_key_platform(platform) {
            let has_active = d.accounts.iter().any(|a| {
                normalize_platform_id(&a.platform) == Some(platform)
                    && a.provider_meta
                        .get("active_profile")
                        .is_some_and(|v| v == "true")
            });
            if !has_active {
                incoming
                    .provider_meta
                    .insert("active_profile".to_string(), "true".to_string());
            }
        }
        let s = upsert_account_locked(&mut d.accounts, incoming);
        let _ = coord.store.save(&d);
        let p = coord.build_platform_pool_summary(&d, platform);
        (s, p)
    };
    coord.bump_revision();
    HubEventLogger::default_logger().info(
        "ACCOUNT",
        format!(
            "已添加 {} API Key 档案：{}",
            platform_display_name(platform),
            saved.email
        ),
    );
    let dto = pool
        .accounts
        .iter()
        .find(|a| a.id == saved.id)
        .cloned()
        .unwrap_or_else(|| saved.to_public_dto(None, None));
    ok_json(json!({
        "ok": true,
        "account": dto,
        "accounts": pool.accounts,
    }))
}

// ==================== 4. 批量导入预览与执行 ====================

pub async fn api_preview_platform_import(
    AxumPath(raw_platform): AxumPath<String>,
    Json(req): Json<AccountImportPreviewRequest>,
) -> ApiResult {
    let platform = match require_platform(&raw_platform) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if platform == PLATFORM_ANTIGRAVITY {
        return crate::accounts_api::api_preview_agy_import(Json(req)).await;
    }
    let raw_for_legacy = match crate::account_export_api::preprocess_import_payload(
        &req.raw_text,
        req.passphrase.as_deref(),
        platform,
    ) {
        crate::account_export_api::ImportPreprocessOutcome::NeedsPassphrase => {
            return ok_json(json!({
                "total": 0,
                "validCount": 0,
                "credentialCount": 0,
                "encryptedBackup": true,
                "requiresPassphrase": true,
                "message": "检测到 .aphbak 口令加密备份包，请输入导出时设置的口令后解析预览。",
                "items": [],
            }));
        }
        crate::account_export_api::ImportPreprocessOutcome::DecryptError(msg) => {
            return ok_json(json!({
                "total": 0,
                "validCount": 0,
                "credentialCount": 0,
                "encryptedBackup": true,
                "requiresPassphrase": true,
                "decryptError": msg,
                "items": [],
            }));
        }
        crate::account_export_api::ImportPreprocessOutcome::CrossPlatformBundle {
            items,
            source_kind,
        } => {
            return crate::account_export_api::build_bundle_preview_response(&items, source_kind);
        }
        crate::account_export_api::ImportPreprocessOutcome::StandardText(text) => text,
    };

    let items = parse_platform_import_batch(platform, &raw_for_legacy);
    let valid_count = items.iter().filter(|i| i.valid).count();
    let credential_count = items
        .iter()
        .filter(|i| {
            i.account_password.is_some()
                || i.totp_secret.is_some()
                || i.recovery_email.is_some()
                || i.api_key.is_some()
        })
        .count();
    let preview: Vec<Value> = items
        .iter()
        .map(|i| {
            json!({
                "lineNumber": i.line_number,
                "email": i.email,
                "label": i.label,
                "authMode": i.auth_mode,
                "valid": i.valid,
                "error": i.error,
                "hasRefreshToken": i.refresh_token.is_some(),
                "hasAccessToken": i.access_token.is_some(),
                "hasApiKey": i.api_key.is_some(),
                "hasPassword": i.account_password.is_some(),
                "hasRecoveryEmail": i.recovery_email.is_some(),
                "hasTotp": i.totp_secret.is_some(),
            })
        })
        .collect();
    ok_json(json!({
        "total": items.len(),
        "validCount": valid_count,
        "credentialCount": credential_count,
        "items": preview,
    }))
}

pub async fn api_import_platform_accounts(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(raw_platform): AxumPath<String>,
    Json(req): Json<AccountImportRtRequest>,
) -> ApiResult {
    let platform = match require_platform(&raw_platform) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if platform == PLATFORM_ANTIGRAVITY {
        return crate::accounts_api::api_import_agy_rt(State(coord), Json(req)).await;
    }

    let raw_for_legacy = match crate::account_export_api::preprocess_import_payload(
        &req.raw_text,
        req.passphrase.as_deref(),
        platform,
    ) {
        crate::account_export_api::ImportPreprocessOutcome::NeedsPassphrase => {
            return err_json(
                StatusCode::BAD_REQUEST,
                "检测到 .aphbak 口令加密备份包，请先输入解密口令。",
            );
        }
        crate::account_export_api::ImportPreprocessOutcome::DecryptError(msg) => {
            return err_json(StatusCode::BAD_REQUEST, msg);
        }
        crate::account_export_api::ImportPreprocessOutcome::CrossPlatformBundle {
            items,
            source_kind,
        } => {
            return crate::account_export_api::import_cross_platform_bundle(
                coord,
                platform,
                items,
                &req,
                source_kind,
            )
            .await;
        }
        crate::account_export_api::ImportPreprocessOutcome::StandardText(text) => text,
    };

    let parsed = parse_platform_import_batch(platform, &raw_for_legacy);
    if parsed.is_empty() {
        return err_json(StatusCode::BAD_REQUEST, "未检测到任何可导入内容");
    }
    let skip_verify = req.skip_verify.unwrap_or(false);
    let seat_id = platform_primary_seat_id(platform);
    let (landing, relay, iso) = match resolve_route_for_seat(&coord, seat_id, req.bound_node_id.as_deref()) {
        Ok(r) => r,
        Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
    };
    let label_prefix = req
        .label_prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut imported = 0usize;
    let mut failed = 0usize;
    let mut results = Vec::with_capacity(parsed.len());

    for (idx, item) in parsed.into_iter().enumerate() {
        if !item.valid {
            failed += 1;
            results.push(json!({
                "lineNumber": item.line_number,
                "ok": false,
                "email": item.email,
                "message": item.error.unwrap_or_else(|| "缺少有效凭据".to_string()),
            }));
            continue;
        }
        if idx > 0 && !skip_verify && item.auth_mode != "api_key" {
            tokio::time::sleep(Duration::from_millis(800)).await;
        }

        let mut meta = item.provider_meta.clone();
        if let Some(ref base) = item.api_base_url {
            match validate_custom_api_base_url(base) {
                Ok(norm) => {
                    meta.insert("api_base_url".to_string(), norm);
                }
                Err(msg) => {
                    failed += 1;
                    results.push(json!({
                        "lineNumber": item.line_number,
                        "ok": false,
                        "email": item.email,
                        "message": msg,
                    }));
                    continue;
                }
            }
        }

        let mut email = item.email.clone();
        let mut display_name = item.display_name.clone();
        let mut access_token = item.access_token.clone();
        let mut refresh_token = item.refresh_token.clone();
        let mut id_token = item.id_token.clone();
        let mut expiry_ts = item.expiry_timestamp;
        let mut status = if item.auth_mode == "api_key" || !skip_verify {
            "valid".to_string()
        } else {
            "unverified".to_string()
        };
        let mut plan_tier = item.plan_tier.clone().or_else(|| {
            if item.auth_mode == "api_key" {
                Some("API KEY".to_string())
            } else {
                None
            }
        });

        // OAuth 验活刷新（经由选定独立出口节点）
        if !skip_verify && item.auth_mode != "api_key" {
            if let Some(ref rt) = refresh_token.clone() {
                match platform {
                    PLATFORM_CODEX => {
                        match refresh_codex_access_token(&coord.connector, relay.as_ref(), &landing, &iso, rt, None).await {
                            Ok(tok) => {
                                let claims = extract_codex_jwt_claims(tok.id_token.as_deref(), Some(&tok.access_token));
                                if email.is_none() {
                                    email = claims.email;
                                }
                                display_name = claims.name;
                                if let Some(aid) = claims.chatgpt_account_id {
                                    meta.insert("chatgpt_account_id".to_string(), aid);
                                }
                                if let Some(until) = claims.subscription_active_until {
                                    meta.insert("subscription_active_until".to_string(), until);
                                }
                                if plan_tier.is_none() {
                                    plan_tier = claims.plan_type;
                                }
                                access_token = Some(tok.access_token);
                                if tok.refresh_token.is_some() {
                                    refresh_token = tok.refresh_token;
                                }
                                if tok.id_token.is_some() {
                                    id_token = tok.id_token;
                                }
                                expiry_ts = Utc::now().timestamp() + tok.expires_in;
                                status = "valid".to_string();
                            }
                            Err(e) => {
                                failed += 1;
                                results.push(json!({
                                    "lineNumber": item.line_number,
                                    "ok": false,
                                    "email": item.email,
                                    "message": e.to_string(),
                                }));
                                continue;
                            }
                        }
                    }
                    PLATFORM_CLAUDE => {
                        match refresh_claude_access_token(&coord.connector, relay.as_ref(), &landing, &iso, rt, None).await {
                            Ok((tok, resolved_email, org_uuid)) => {
                                if email.is_none() {
                                    email = resolved_email;
                                }
                                if let Some(org) = org_uuid {
                                    meta.insert("org_uuid".to_string(), org);
                                }
                                access_token = Some(tok.access_token);
                                if tok.refresh_token.is_some() {
                                    refresh_token = tok.refresh_token;
                                }
                                expiry_ts = Utc::now().timestamp() + tok.expires_in;
                                status = "valid".to_string();
                            }
                            Err(e) => {
                                failed += 1;
                                results.push(json!({
                                    "lineNumber": item.line_number,
                                    "ok": false,
                                    "email": item.email,
                                    "message": e.to_string(),
                                }));
                                continue;
                            }
                        }
                    }
                    PLATFORM_GEMINI_CLI => {
                        let pref_aud = id_token.as_deref().and_then(decode_jwt_aud_unverified);
                        let cands = match resolve_gemini_cli_oauth_candidates(&coord, pref_aud.as_deref()) {
                            Ok(c) => c,
                            Err(e) => {
                                failed += 1;
                                results.push(json!({
                                    "lineNumber": item.line_number,
                                    "ok": false,
                                    "email": item.email,
                                    "message": e.to_string(),
                                }));
                                continue;
                            }
                        };
                        match refresh_token_auto_match_with_cache(
                            &coord,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            &cands,
                            rt,
                            false,
                        )
                        .await
                        {
                            Ok((tok, cfg)) => {
                                let jwt_hint = tok.id_token.as_deref().and_then(decode_jwt_email_unverified);
                                let ui = fetch_google_userinfo(&coord.connector, relay.as_ref(), &landing, &iso, &cfg, &tok.access_token).await.ok();
                                if email.is_none() {
                                    email = ui.as_ref().map(|u| u.email.clone()).or_else(|| jwt_hint.as_ref().map(|(e, _)| e.clone()));
                                }
                                display_name = ui.and_then(|u| u.display_name).or_else(|| jwt_hint.and_then(|(_, n)| n));
                                access_token = Some(tok.access_token);
                                if tok.refresh_token.is_some() {
                                    refresh_token = tok.refresh_token;
                                }
                                if tok.id_token.is_some() {
                                    id_token = tok.id_token;
                                }
                                expiry_ts = Utc::now().timestamp() + tok.expires_in;
                                status = "valid".to_string();
                            }
                            Err(e) => {
                                failed += 1;
                                results.push(json!({
                                    "lineNumber": item.line_number,
                                    "ok": false,
                                    "email": item.email,
                                    "message": e.to_string(),
                                }));
                                continue;
                            }
                        }
                    }
                    PLATFORM_KIRO => {
                        let reg = meta.get("idc_region").map(String::as_str);
                        let cid = item.extra_secrets.get("kiro_client_id").map(String::as_str);
                        let csec = item.extra_secrets.get("kiro_client_secret").map(String::as_str);
                        match refresh_kiro_access_token(
                            &coord.connector,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            rt,
                            reg,
                            cid,
                            csec,
                            None,
                        )
                        .await
                        {
                            Ok((at, rt_new, exp_in)) => {
                                access_token = Some(at);
                                if rt_new.is_some() {
                                    refresh_token = rt_new;
                                }
                                expiry_ts = Utc::now().timestamp() + exp_in;
                                status = "valid".to_string();
                            }
                            Err(e) => {
                                failed += 1;
                                results.push(json!({
                                    "lineNumber": item.line_number,
                                    "ok": false,
                                    "email": item.email,
                                    "message": e.to_string(),
                                }));
                                continue;
                            }
                        }
                    }
                    PLATFORM_CODEBUDDY => {
                        let reg = normalize_codebuddy_region(meta.get("region_edition").map(String::as_str));
                        match refresh_codebuddy_access_token(
                            &coord.connector,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            &reg,
                            rt,
                        )
                        .await
                        {
                            Ok(tok) => {
                                access_token = Some(tok.access_token);
                                if tok.refresh_token.is_some() {
                                    refresh_token = tok.refresh_token;
                                }
                                if let Some(d) = tok.domain {
                                    meta.insert("domain".to_string(), d);
                                }
                                expiry_ts = tok.expiry_timestamp;
                                status = "valid".to_string();
                            }
                            Err(e) => {
                                failed += 1;
                                results.push(json!({
                                    "lineNumber": item.line_number,
                                    "ok": false,
                                    "email": item.email,
                                    "message": e.to_string(),
                                }));
                                continue;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let quota_snap = if !skip_verify && item.auth_mode != "api_key" {
            best_effort_fetch_platform_quota(
                &coord,
                platform,
                relay.as_ref(),
                &landing,
                &iso,
                access_token.as_deref(),
                &meta,
            )
            .await
        } else {
            None
        };
        if let Some(qt) = quota_snap.as_ref().and_then(|q| q.plan_tier.clone()) {
            plan_tier = Some(qt);
        }

        let resolved_email = email.unwrap_or_else(|| format!("{platform}-{}@imported.local", new_short_hex(6)));
        let merged_label = match (item.label, label_prefix.as_ref()) {
            (Some(l), _) if !l.trim().is_empty() => Some(l),
            (_, Some(p)) => Some(p.clone()),
            _ => None,
        };

        let mut acct = ManagedAccount {
            id: format!("acct_{}", new_short_hex(8)),
            platform: platform.to_string(),
            email: resolved_email,
            display_name,
            label: merged_label,
            source: if item.auth_mode == "api_key" { "api_key" } else { "rt" }.to_string(),
            auth_mode: item.auth_mode,
            provider_meta: meta,
            plan_tier,
            quota: quota_snap,
            refresh_token,
            access_token,
            id_token,
            expiry_timestamp: expiry_ts,
            account_password: item.account_password,
            recovery_email: item.recovery_email,
            totp_secret: item.totp_secret,
            bound_node_id: req
                .bound_node_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            status,
            last_refreshed_at: if !skip_verify {
                Some(Local::now().fixed_offset())
            } else {
                None
            },
            ..ManagedAccount::default()
        };
        if let Some(k) = item.api_key {
            acct.set_api_key_secret(Some(k));
        }
        for (ek, ev) in item.extra_secrets {
            acct.set_extra_secret_field(&ek, Some(ev));
        }

        let saved = {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            if is_generic_cli_api_key_platform(platform) {
                let has_active = d.accounts.iter().any(|a| {
                    normalize_platform_id(&a.platform) == Some(platform)
                        && a.provider_meta
                            .get("active_profile")
                            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
                });
                if !has_active {
                    acct.provider_meta
                        .insert("active_profile".to_string(), "true".to_string());
                }
            }
            let s = upsert_account_locked(&mut d.accounts, acct);
            let _ = coord.store.save(&d);
            s
        };
        imported += 1;
        results.push(json!({
            "lineNumber": item.line_number,
            "ok": true,
            "id": saved.id,
            "email": saved.email,
            "message": "已加密入库",
        }));
    }

    coord.bump_revision();
    let pool = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        coord.build_platform_pool_summary(&d, platform)
    };
    ok_json(json!({
        "importedCount": imported,
        "failedCount": failed,
        "results": results,
        "accounts": pool.accounts,
    }))
}

// ==================== 5. 单账号编辑 / 删除 / 按需加密凭据查看 ====================

pub async fn api_query_platform_account_secrets(
    State(coord): State<Arc<HubCoordinator>>,
    headers: HeaderMap,
    AxumPath((_raw_platform, id)): AxumPath<(String, String)>,
) -> Response {
    crate::accounts_api::api_query_agy_account_secrets(State(coord), headers, AxumPath(id)).await
}

pub async fn api_update_platform_account(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath((raw_platform, id)): AxumPath<(String, String)>,
    Json(req): Json<AccountUpdateRequest>,
) -> ApiResult {
    let platform = match require_platform(&raw_platform) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) else {
        return err_json(StatusCode::NOT_FOUND, "未找到指定账号");
    };

    if let Some(label) = req.label {
        let trimmed = label.trim();
        acct.label = if trimmed.is_empty() { None } else { Some(trimmed.to_string()) };
    }
    if req.clear_plan_tier.unwrap_or(false) {
        acct.plan_tier = None;
    } else if let Some(tier) = req.plan_tier {
        let trimmed = tier.trim();
        acct.plan_tier = if trimmed.is_empty() { None } else { Some(trimmed.to_uppercase()) };
    }
    if req.clear_membership_expires_at.unwrap_or(false) {
        acct.membership_expires_at = None;
        acct.provider_meta.remove("subscription_active_until");
        acct.provider_meta
            .insert("membership_expires_suppressed".to_string(), "1".to_string());
        if let Some(ref mut q) = acct.quota {
            q.subscription_expires_at = None;
        }
    } else if let Some(raw_exp) = req.membership_expires_at {
        let trimmed = raw_exp.trim();
        if trimmed.is_empty() {
            acct.membership_expires_at = None;
            acct.provider_meta.remove("subscription_active_until");
            acct.provider_meta
                .insert("membership_expires_suppressed".to_string(), "1".to_string());
            if let Some(ref mut q) = acct.quota {
                q.subscription_expires_at = None;
            }
        } else {
            match aph_core::normalize_membership_expires_at(trimmed) {
                Ok(norm) => {
                    acct.membership_expires_at = Some(norm);
                    acct.provider_meta.remove("membership_expires_suppressed");
                }
                Err(msg) => return err_json(StatusCode::BAD_REQUEST, msg),
            }
        }
    }
    if req.clear_bound_node.unwrap_or(false) {
        acct.bound_node_id = None;
    } else if let Some(node_id) = req.bound_node_id {
        let trimmed = node_id.trim();
        acct.bound_node_id = if trimmed.is_empty() { None } else { Some(trimmed.to_string()) };
    }
    if req.clear_password.unwrap_or(false) {
        acct.account_password = None;
    } else if let Some(pwd) = req.account_password {
        if !pwd.is_empty() && pwd != "••••••••" {
            acct.account_password = Some(pwd);
        }
    }
    if req.clear_recovery_email.unwrap_or(false) {
        acct.recovery_email = None;
    } else if let Some(rec) = req.recovery_email {
        let trimmed = rec.trim();
        acct.recovery_email = if trimmed.is_empty() { None } else { Some(trimmed.to_string()) };
    }
    if req.clear_totp.unwrap_or(false) {
        acct.totp_secret = None;
    } else if let Some(raw_totp) = req.totp_secret {
        let trimmed = raw_totp.trim();
        if !trimmed.is_empty() && trimmed != "••••••••" {
            match normalize_totp_secret(trimmed) {
                Ok(norm) => acct.totp_secret = Some(norm),
                Err(e) => return err_json(StatusCode::BAD_REQUEST, format!("2FA 密钥无效: {e}")),
            }
        }
    }
    if req.clear_api_key.unwrap_or(false) {
        acct.set_api_key_secret(None);
    } else if let Some(key) = req.api_key {
        let trimmed = key.trim();
        if !trimmed.is_empty() && trimmed != "••••••••" {
            acct.set_api_key_secret(Some(trimmed.to_string()));
        }
    }
    if req.clear_api_base_url.unwrap_or(false) {
        acct.provider_meta.remove("api_base_url");
    } else if let Some(base) = req.api_base_url {
        let trimmed = base.trim();
        if trimmed.is_empty() {
            acct.provider_meta.remove("api_base_url");
        } else {
            match validate_custom_api_base_url(trimmed) {
                Ok(norm) => {
                    acct.provider_meta.insert("api_base_url".to_string(), norm);
                }
                Err(msg) => return err_json(StatusCode::BAD_REQUEST, msg),
            }
        }
    }
    if let Some(model) = req.model_override {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            acct.provider_meta.remove("model_override");
        } else {
            acct.provider_meta.insert("model_override".to_string(), trimmed.to_string());
        }
    }
    if platform == PLATFORM_CLAUDE {
        if let Some(auth_env) = req.claude_auth_env {
            let trimmed = auth_env.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("ANTHROPIC_API_KEY") {
                acct.provider_meta.remove("claude_auth_env");
            } else if trimmed.eq_ignore_ascii_case("ANTHROPIC_AUTH_TOKEN") {
                acct.provider_meta.insert(
                    "claude_auth_env".to_string(),
                    "ANTHROPIC_AUTH_TOKEN".to_string(),
                );
            } else {
                return err_json(
                    StatusCode::BAD_REQUEST,
                    "无效的 Claude 鉴权变量名，仅支持 ANTHROPIC_API_KEY 或 ANTHROPIC_AUTH_TOKEN",
                );
            }
        }
    }

    let _ = coord.store.save(&d);
    let pool = coord.build_platform_pool_summary(&d, platform);
    let dto = pool
        .accounts
        .into_iter()
        .find(|a| a.id == id)
        .unwrap_or_default();
    drop(d);
    coord.bump_revision();
    ok_json(dto)
}

pub async fn api_delete_platform_account(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath((raw_platform, id)): AxumPath<(String, String)>,
) -> ApiResult {
    let norm_plat = normalize_platform_id(&raw_platform);
    let was_active_cli = if let Some(p) = norm_plat.filter(|p| is_generic_cli_api_key_platform(p)) {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.accounts.iter().any(|a| {
            a.id == id
                && normalize_platform_id(&a.platform) == Some(p)
                && a.provider_meta
                    .get("active_profile")
                    .is_some_and(|v| v.eq_ignore_ascii_case("true"))
        })
    } else {
        false
    };
    let res = crate::accounts_api::api_delete_agy_account(State(Arc::clone(&coord)), AxumPath(id)).await;
    if was_active_cli && res.0 == StatusCode::OK {
        if let Some(p) = norm_plat {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            let has_active = d.accounts.iter().any(|a| {
                normalize_platform_id(&a.platform) == Some(p)
                    && a.provider_meta
                        .get("active_profile")
                        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
            });
            if !has_active {
                if let Some(first) = d
                    .accounts
                    .iter_mut()
                    .find(|a| normalize_platform_id(&a.platform) == Some(p))
                {
                    first
                        .provider_meta
                        .insert("active_profile".to_string(), "true".to_string());
                    let _ = coord.store.save(&d);
                    drop(d);
                    coord.bump_revision();
                }
            }
        }
    }
    res
}

// ==================== 6. 单账号检活刷新（单号互斥锁 + 磁盘比新吸收 + 懒刷新 + 轮换 RT 原子回写） ====================

/// 懒刷新安全余量（秒）：现有 Access Token 距过期 > 5 分钟时优先直接查配额，避免无意义消耗 RT 触发轮换撞车
pub const LAZY_REFRESH_MARGIN_SECS: i64 = 300;
/// 休眠账号防闲置过期保活周期（7 天）：即使未勾选“刷新全部”，也低频为休眠号走专属节点保活一次
pub const DORMANT_KEEPALIVE_SECS: i64 = 7 * 24 * 3600;
const DORMANT_KEEPALIVE_COOLDOWN_SECS: i64 = 30 * 60;

fn dormant_keepalive_attempt_map() -> &'static std::sync::Mutex<HashMap<String, i64>> {
    static MAP: std::sync::OnceLock<std::sync::Mutex<HashMap<String, i64>>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn is_placeholder_email_local(email: &str) -> bool {
    let t = email.trim().to_ascii_lowercase();
    t.is_empty() || t.ends_with(".local")
}

/// 实时无缓存读取本机指定平台当前活跃凭据
fn read_fresh_local_platform_cred(
    platform: &str,
    custom_home: Option<&std::path::Path>,
) -> Option<aph_apps::LocalPlatformCredential> {
    match platform {
        PLATFORM_CODEX => read_local_codex_credential(custom_home).ok().flatten(),
        PLATFORM_CLAUDE => read_local_claude_credential(custom_home, false).ok().flatten(),
        PLATFORM_GEMINI_CLI => read_local_gemini_cli_credential(custom_home).ok().flatten(),
        PLATFORM_KIRO => read_local_kiro_credential(custom_home).ok().flatten(),
        PLATFORM_CODEBUDDY => read_local_codebuddy_credential(None, custom_home).ok().flatten(),
        _ => None,
    }
}

fn local_cred_matches_account(
    acct: &ManagedAccount,
    local: &aph_apps::LocalPlatformCredential,
    extra_match_rt: Option<&str>,
) -> bool {
    if !is_placeholder_email_local(&acct.email)
        && !is_placeholder_email_local(&local.email)
        && acct.email.eq_ignore_ascii_case(&local.email)
    {
        return true;
    }
    if let Some(lrt) = local.refresh_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if acct
            .refresh_token
            .as_deref()
            .map(str::trim)
            .is_some_and(|r| r == lrt)
        {
            return true;
        }
        if extra_match_rt.map(str::trim).is_some_and(|r| !r.is_empty() && r == lrt) {
            return true;
        }
    }
    false
}

/// 刷新前磁盘-保险库比新吸收：
/// 若本机客户端（如 Claude Code / Codex CLI / Kiro / CodeBuddy）已在后台自行轮换出更新的 RT/AT，
/// 刷新前优先吸收磁盘上的最新凭据，绝不用保险库里的旧 RT 去撞上游重放检测！
pub fn absorb_fresher_local_cred_for_account(
    platform: &str,
    acct: &mut ManagedAccount,
    local: &aph_apps::LocalPlatformCredential,
) -> bool {
    if !matches!(
        platform,
        PLATFORM_CODEX | PLATFORM_CLAUDE | PLATFORM_GEMINI_CLI | PLATFORM_KIRO | PLATFORM_CODEBUDDY
    ) {
        return false;
    }
    if !local_cred_matches_account(acct, local, None) {
        return false;
    }
    let local_has_tok = local
        .access_token
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || local
            .refresh_token
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
    if !local_has_tok {
        return false;
    }
    let rt_changed = local
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|lrt| acct.refresh_token.as_deref().map(str::trim) != Some(lrt));
    let local_is_fresher = local.expiry_timestamp > acct.expiry_timestamp + 30
        || (rt_changed && local.expiry_timestamp > 0 && local.expiry_timestamp >= acct.expiry_timestamp);
    if !local_is_fresher {
        return false;
    }
    if let Some(ref at) = local.access_token {
        if !at.trim().is_empty() {
            acct.access_token = Some(at.clone());
        }
    }
    if let Some(ref rt) = local.refresh_token {
        if !rt.trim().is_empty() {
            acct.refresh_token = Some(rt.clone());
        }
    }
    if let Some(ref idt) = local.id_token {
        if !idt.trim().is_empty() {
            acct.id_token = Some(idt.clone());
        }
    }
    if local.expiry_timestamp > 0 {
        acct.expiry_timestamp = local.expiry_timestamp;
    }
    true
}

fn try_absorb_fresher_local_cred(
    coord: &HubCoordinator,
    platform: &str,
    acct: &mut ManagedAccount,
) -> bool {
    let Some(local) = read_fresh_local_platform_cred(platform, coord.custom_user_home.as_deref()) else {
        return false;
    };
    if absorb_fresher_local_cred_for_account(platform, acct, &local) {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(stored) = d.accounts.iter_mut().find(|a| a.id == acct.id) {
            stored.access_token = acct.access_token.clone();
            stored.refresh_token = acct.refresh_token.clone();
            stored.id_token = acct.id_token.clone();
            stored.expiry_timestamp = acct.expiry_timestamp;
            let _ = coord.store.save(&d);
        }
        HubEventLogger::default_logger().info(
            "ACCOUNT",
            format!(
                "已从本机磁盘吸收更新后的 {} 活跃凭据 ({})，避免旧 RT 撞车",
                platform_display_name(platform),
                acct.email
            ),
        );
        return true;
    }
    false
}

/// 轮换 RT 原子回写本机活跃凭据：
/// 当 Hub 刷新拿到了新的 RT/AT，且该账号正是本机客户端当前激活号时，立即原子回写本机凭据文件，
/// 彻底消除“Hub 已轮换出新 RT，但本机 CLI 仍拿着旧 RT 下次一刷把整条会话撞废”的问题。
pub fn sync_rotated_token_to_local_disk_if_active(
    coord: &HubCoordinator,
    platform: &str,
    acct: &ManagedAccount,
    prev_rt: Option<&str>,
    prev_at: Option<&str>,
) -> bool {
    let rt_changed = acct.refresh_token.as_deref().map(str::trim) != prev_rt.map(str::trim);
    let at_changed = acct.access_token.as_deref().map(str::trim) != prev_at.map(str::trim);
    if !rt_changed && !at_changed {
        return false;
    }
    let Some(local) = read_fresh_local_platform_cred(platform, coord.custom_user_home.as_deref()) else {
        return false;
    };
    if !local_cred_matches_account(acct, &local, prev_rt) {
        return false;
    }
    // 防止意外用更旧的过期时间覆盖本机更新的凭据
    if local.expiry_timestamp > 0
        && acct.expiry_timestamp > 0
        && local.expiry_timestamp > acct.expiry_timestamp + 30
    {
        return false;
    }

    let write_res: Result<Vec<String>, String> = match platform {
        PLATFORM_CODEX => write_local_codex_credential(acct, coord.custom_user_home.as_deref()),
        PLATFORM_CLAUDE => write_local_claude_credential(acct, coord.custom_user_home.as_deref(), true),
        PLATFORM_GEMINI_CLI => write_local_gemini_cli_credential(acct, coord.custom_user_home.as_deref()),
        PLATFORM_KIRO => match acct.access_token.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(at) => {
                let cid = acct.extra_secret_field("kiro_client_id");
                let csec = acct.extra_secret_field("kiro_client_secret");
                write_local_kiro_credential(
                    at,
                    acct.refresh_token.as_deref(),
                    acct.expiry_timestamp,
                    &acct.provider_meta,
                    cid.as_deref(),
                    csec.as_deref(),
                    coord.custom_user_home.as_deref(),
                )
            }
            None => return false,
        },
        PLATFORM_CODEBUDDY => {
            // CodeBuddy 仅在 IDE 未运行时同步写 SQLite，CLI ~/.codebuddy/auth.json 始终安全可写
            let ide_running = {
                let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                d.seats
                    .iter()
                    .find(|s| s.id.eq_ignore_ascii_case("codebuddy"))
                    .is_some_and(|s| coord.takeover_service.inspect_seat(s).is_process_running)
            };
            if ide_running {
                return false;
            }
            match acct.access_token.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(at) => {
                    let reg = normalize_codebuddy_region(
                        acct.provider_meta.get("region_edition").map(String::as_str),
                    );
                    write_local_codebuddy_credential(
                        at,
                        acct.refresh_token.as_deref(),
                        &acct.email,
                        &reg,
                        acct.expiry_timestamp,
                        &acct.provider_meta,
                        coord.custom_user_home.as_deref(),
                    )
                }
                None => return false,
            }
        }
        _ => return false,
    };

    if write_res.is_ok() {
        coord.invalidate_local_cred_cache();
        HubEventLogger::default_logger().info(
            "ACCOUNT",
            format!(
                "检测到本机激活号 {} ({}) RT/Token 轮换，已自动原子回写本机凭据防撞车",
                platform_display_name(platform),
                acct.email
            ),
        );
        true
    } else {
        false
    }
}

struct TokenRefreshOutcome {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expiry_timestamp: i64,
    email: Option<String>,
    meta_updates: BTreeMap<String, String>,
}

async fn perform_platform_token_refresh(
    coord: &HubCoordinator,
    platform: &str,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    refresh_tok: &str,
    acct_snap: &ManagedAccount,
    meta: &BTreeMap<String, String>,
) -> Result<Option<TokenRefreshOutcome>, (StatusCode, String, Option<&'static str>)> {
    let now_ts = Utc::now().timestamp();
    match platform {
        PLATFORM_CODEX => {
            match refresh_codex_access_token(&coord.connector, relay, landing, iso, refresh_tok, None).await {
                Ok(tok) => {
                    let claims = extract_codex_jwt_claims(tok.id_token.as_deref(), Some(&tok.access_token));
                    let mut updates = BTreeMap::new();
                    if let Some(aid) = claims.chatgpt_account_id {
                        updates.insert("chatgpt_account_id".to_string(), aid);
                    }
                    if let Some(until) = claims.subscription_active_until {
                        updates.insert("subscription_active_until".to_string(), until);
                    }
                    Ok(Some(TokenRefreshOutcome {
                        access_token: tok.access_token,
                        refresh_token: tok.refresh_token,
                        id_token: tok.id_token,
                        expiry_timestamp: now_ts + tok.expires_in,
                        email: claims.email,
                        meta_updates: updates,
                    }))
                }
                Err(OAuthError::Revoked(msg)) => Err((StatusCode::UNAUTHORIZED, msg, Some("revoked"))),
                Err(OAuthError::RateLimited(msg)) => {
                    let _ = record_platform_rate_limit_429(platform);
                    Err((StatusCode::TOO_MANY_REQUESTS, msg, None))
                }
                Err(e) => Err((StatusCode::BAD_GATEWAY, e.to_string(), Some("valid"))),
            }
        }
        PLATFORM_CLAUDE => {
            match refresh_claude_access_token(&coord.connector, relay, landing, iso, refresh_tok, None).await {
                Ok((tok, em, org)) => {
                    let mut updates = BTreeMap::new();
                    if let Some(o) = org {
                        updates.insert("org_uuid".to_string(), o);
                    }
                    Ok(Some(TokenRefreshOutcome {
                        access_token: tok.access_token,
                        refresh_token: tok.refresh_token,
                        id_token: None,
                        expiry_timestamp: now_ts + tok.expires_in,
                        email: em,
                        meta_updates: updates,
                    }))
                }
                Err(OAuthError::Revoked(msg)) => Err((StatusCode::UNAUTHORIZED, msg, Some("revoked"))),
                Err(OAuthError::RateLimited(msg)) => {
                    let _ = record_platform_rate_limit_429(platform);
                    Err((StatusCode::TOO_MANY_REQUESTS, msg, None))
                }
                Err(e) => Err((StatusCode::BAD_GATEWAY, e.to_string(), Some("valid"))),
            }
        }
        PLATFORM_GEMINI_CLI => {
            let pref_aud = acct_snap
                .id_token
                .as_deref()
                .and_then(decode_jwt_aud_unverified);
            let cands = resolve_gemini_cli_oauth_candidates(coord, pref_aud.as_deref())
                .map_err(|e| (StatusCode::PRECONDITION_REQUIRED, e.to_string(), None))?;
            match refresh_token_auto_match_with_cache(
                coord,
                relay,
                landing,
                iso,
                &cands,
                refresh_tok,
                false,
            )
            .await
            {
                Ok((tok, cfg)) => {
                    let ui = fetch_google_userinfo(&coord.connector, relay, landing, iso, &cfg, &tok.access_token)
                        .await
                        .ok();
                    Ok(Some(TokenRefreshOutcome {
                        access_token: tok.access_token,
                        refresh_token: tok.refresh_token,
                        id_token: tok.id_token,
                        expiry_timestamp: now_ts + tok.expires_in,
                        email: ui.map(|u| u.email),
                        meta_updates: BTreeMap::new(),
                    }))
                }
                Err(OAuthError::Revoked(msg)) => Err((StatusCode::UNAUTHORIZED, msg, Some("revoked"))),
                Err(e) => Err((StatusCode::BAD_GATEWAY, e.to_string(), Some("valid"))),
            }
        }
        PLATFORM_KIRO => {
            let reg = meta.get("idc_region").map(String::as_str);
            let cid = acct_snap.extra_secret_field("kiro_client_id");
            let csec = acct_snap.extra_secret_field("kiro_client_secret");
            match refresh_kiro_access_token(
                &coord.connector,
                relay,
                landing,
                iso,
                refresh_tok,
                reg,
                cid.as_deref(),
                csec.as_deref(),
                None,
            )
            .await
            {
                Ok((at, rt_new, exp_in)) => Ok(Some(TokenRefreshOutcome {
                    access_token: at,
                    refresh_token: rt_new,
                    id_token: None,
                    expiry_timestamp: now_ts + exp_in,
                    email: None,
                    meta_updates: BTreeMap::new(),
                })),
                Err(OAuthError::Revoked(msg)) => Err((StatusCode::UNAUTHORIZED, msg, Some("revoked"))),
                Err(OAuthError::RateLimited(msg)) => {
                    let _ = record_platform_rate_limit_429(platform);
                    Err((StatusCode::TOO_MANY_REQUESTS, msg, None))
                }
                Err(e) => Err((StatusCode::BAD_GATEWAY, e.to_string(), Some("valid"))),
            }
        }
        PLATFORM_CODEBUDDY => {
            let reg = normalize_codebuddy_region(meta.get("region_edition").map(String::as_str));
            match refresh_codebuddy_access_token(&coord.connector, relay, landing, iso, &reg, refresh_tok).await {
                Ok(tok) => {
                    let mut updates = BTreeMap::new();
                    if let Some(d) = tok.domain {
                        updates.insert("domain".to_string(), d);
                    }
                    Ok(Some(TokenRefreshOutcome {
                        access_token: tok.access_token,
                        refresh_token: tok.refresh_token,
                        id_token: None,
                        expiry_timestamp: tok.expiry_timestamp,
                        email: None,
                        meta_updates: updates,
                    }))
                }
                Err(OAuthError::Revoked(msg)) => Err((StatusCode::UNAUTHORIZED, msg, Some("revoked"))),
                Err(OAuthError::RateLimited(msg)) => {
                    let _ = record_platform_rate_limit_429(platform);
                    Err((StatusCode::TOO_MANY_REQUESTS, msg, None))
                }
                Err(e) => Err((StatusCode::BAD_GATEWAY, e.to_string(), Some("valid"))),
            }
        }
        _ => Ok(None),
    }
}

pub async fn api_refresh_platform_account(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath((raw_platform, id)): AxumPath<(String, String)>,
) -> ApiResult {
    let platform = match require_platform(&raw_platform) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if platform == PLATFORM_ANTIGRAVITY {
        return crate::accounts_api::api_refresh_agy_account(State(coord), AxumPath(id)).await;
    }

    // 单账号互斥锁：避免后台巡检、手动检活与切号前续期并发发起 RT 轮换撞车
    let _acct_guard = coord.account_refresh_lock(&id).lock_owned().await;

    let mut acct_snap = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(a) = d.accounts.iter().find(|a| a.id == id) else {
            return err_json(StatusCode::NOT_FOUND, "未找到指定账号");
        };
        a.clone()
    };
    if acct_snap.auth_mode.eq_ignore_ascii_case("api_key") {
        let seat_id = platform_primary_seat_id(platform);
        let (landing, relay, iso) =
            match resolve_route_for_seat(&coord, seat_id, acct_snap.bound_node_id.as_deref()) {
                Ok(r) => r,
                Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
            };
        let key_opt = acct_snap
            .api_key_secret()
            .or_else(|| acct_snap.extra_secret_field("windsurf_api_key"))
            .or_else(|| acct_snap.access_token.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let Some(api_key) = key_opt else {
            mark_account_status_err(&coord, &id, "revoked", "缺少有效的 API Key 密钥");
            return err_json(StatusCode::BAD_REQUEST, "该档案缺少有效 API Key 密钥");
        };

        // Windsurf API Key 档案复用 GetPlanStatus 经由自定义中转/官方端点真实探测套餐与配额
        if platform == PLATFORM_WINDSURF {
            let srv = acct_snap
                .provider_meta
                .get("api_base_url")
                .or_else(|| acct_snap.provider_meta.get("api_server_url"))
                .map(String::as_str);
            return match fetch_windsurf_plan_and_quota(
                &coord.connector,
                relay.as_ref(),
                &landing,
                &iso,
                &api_key,
                srv,
            )
            .await
            {
                Ok((em_opt, name_opt, snap)) => {
                    let dto = {
                        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(a) = d.accounts.iter_mut().find(|a| a.id == id) {
                            a.status = "valid".to_string();
                            a.last_error = None;
                            if let Some(em) = em_opt.filter(|s| !s.trim().is_empty()) {
                                if a.email.starts_with("Windsurf API Key") {
                                    a.email = em;
                                }
                            }
                            if let Some(nm) = name_opt.filter(|s| !s.trim().is_empty()) {
                                a.display_name = Some(nm);
                            }
                            if snap.plan_tier.is_some() {
                                a.plan_tier = snap.plan_tier.clone();
                            }
                            a.quota = Some(snap);
                            a.last_refreshed_at = Some(Local::now().fixed_offset());
                        }
                        let _ = coord.store.save(&d);
                        let pool = coord.build_platform_pool_summary(&d, platform);
                        pool.accounts.into_iter().find(|a| a.id == id).unwrap_or_default()
                    };
                    coord.bump_revision();
                    ok_json(json!({
                        "ok": true,
                        "nodeName": landing.name,
                        "message": "Windsurf API Key 检活与配额刷新成功",
                        "account": dto
                    }))
                }
                Err(OAuthError::Revoked(msg)) => {
                    mark_account_status_err(&coord, &id, "revoked", &msg);
                    err_json(StatusCode::UNAUTHORIZED, msg)
                }
                Err(e) => {
                    let msg = e.to_string();
                    mark_account_status_err(&coord, &id, "valid", &msg);
                    err_json(StatusCode::BAD_GATEWAY, msg)
                }
            };
        }

        // 其他全平台 API Key / 自定义中转档案：发起真实轻量 /models 鉴权连通性探针
        match probe_api_key_endpoint(
            &coord.connector,
            relay.as_ref(),
            &landing,
            &iso,
            platform,
            &api_key,
            &acct_snap.provider_meta,
        )
        .await
        {
            Ok(outcome) if outcome.revoked => {
                mark_account_status_err(&coord, &id, "revoked", &outcome.detail);
                return err_json(StatusCode::UNAUTHORIZED, outcome.detail);
            }
            Ok(outcome) => {
                let dto = {
                    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(a) = d.accounts.iter_mut().find(|a| a.id == id) {
                        a.status = "valid".to_string();
                        a.last_error = None;
                        a.last_refreshed_at = Some(Local::now().fixed_offset());
                    }
                    let _ = coord.store.save(&d);
                    let pool = coord.build_platform_pool_summary(&d, platform);
                    pool.accounts.into_iter().find(|a| a.id == id).unwrap_or_default()
                };
                coord.bump_revision();
                return ok_json(json!({
                    "ok": true,
                    "nodeName": landing.name,
                    "latencyMs": outcome.latency_ms,
                    "modelCount": outcome.model_count,
                    "message": outcome.detail,
                    "account": dto
                }));
            }
            Err(OAuthError::RateLimited(msg)) => {
                return err_json(StatusCode::TOO_MANY_REQUESTS, msg);
            }
            Err(e) => {
                let msg = e.to_string();
                let keep_st = if acct_snap.status.eq_ignore_ascii_case("revoked") {
                    "revoked"
                } else {
                    "valid"
                };
                mark_account_status_err(&coord, &id, keep_st, &msg);
                return err_json(StatusCode::BAD_GATEWAY, msg);
            }
        }
    }

    // 1. 刷新前先做磁盘-保险库比新吸收，若本机 CLI 已自行轮换出更新的 RT，立即吸收避免旧 RT 撞废
    let _ = try_absorb_fresher_local_cred(&coord, platform, &mut acct_snap);

    let seat_id = platform_primary_seat_id(platform);
    let (landing, relay, iso) = match resolve_route_for_seat(&coord, seat_id, acct_snap.bound_node_id.as_deref()) {
        Ok(r) => r,
        Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
    };

    let orig_rt = acct_snap.refresh_token.clone().filter(|s| !s.trim().is_empty());
    let orig_at = acct_snap.access_token.clone().filter(|s| !s.trim().is_empty());
    let now_ts = Utc::now().timestamp();
    let mut new_at = orig_at.clone();
    let mut new_rt = orig_rt.clone();
    let mut new_idt = acct_snap.id_token.clone();
    let mut new_exp = acct_snap.expiry_timestamp;
    let mut new_email: Option<String> = None;
    let mut new_meta = acct_snap.provider_meta.clone();

    let has_oauth_override = coord
        .oauth_endpoint_override
        .lock()
        .ok()
        .is_some_and(|g| g.is_some());
    let supports_rt_refresh = matches!(
        platform,
        PLATFORM_CODEX | PLATFORM_CLAUDE | PLATFORM_GEMINI_CLI | PLATFORM_KIRO | PLATFORM_CODEBUDDY
    );

    // 2. 懒刷新保护：若现有 Access Token 距过期仍有 >5 分钟余量，先直接复用 AT 查配额，仅在 401/过期时才消耗 RT 刷新
    let can_try_lazy = !has_oauth_override
        && new_at.as_deref().is_some_and(|s| !s.trim().is_empty())
        && (new_exp == 0 || new_exp > now_ts + LAZY_REFRESH_MARGIN_SECS);

    let mut quota_detail_opt: Option<QuotaFetchDetail> = None;
    let mut need_rt_refresh = !can_try_lazy;

    if can_try_lazy {
        match fetch_platform_quota_detailed(
            &coord,
            platform,
            relay.as_ref(),
            &landing,
            &iso,
            new_at.as_deref(),
            &new_meta,
        )
        .await
        {
            Ok(d) => {
                if d.quota.is_some() || d.banned || !supports_rt_refresh || orig_rt.is_none() {
                    quota_detail_opt = Some(d);
                    need_rt_refresh = false;
                } else {
                    need_rt_refresh = true;
                }
            }
            Err(OAuthError::Revoked(_)) if supports_rt_refresh && orig_rt.is_some() => {
                need_rt_refresh = true;
            }
            Err(OAuthError::Revoked(msg)) => {
                mark_account_status_err(&coord, &id, "revoked", &msg);
                return err_json(StatusCode::UNAUTHORIZED, msg);
            }
            Err(OAuthError::RateLimited(msg)) => {
                return err_json(StatusCode::TOO_MANY_REQUESTS, msg);
            }
            Err(e) => {
                let msg = e.to_string();
                mark_account_status_err(&coord, &id, "valid", &msg);
                return err_json(StatusCode::BAD_GATEWAY, msg);
            }
        }
    }

    let mut lazy_reused = !need_rt_refresh;
    if need_rt_refresh {
        if let Some(ref refresh_tok) = orig_rt {
            match perform_platform_token_refresh(
                &coord,
                platform,
                relay.as_ref(),
                &landing,
                &iso,
                refresh_tok,
                &acct_snap,
                &new_meta,
            )
            .await
            {
                Ok(Some(out)) => {
                    lazy_reused = false;
                    new_at = Some(out.access_token);
                    if out.refresh_token.is_some() {
                        new_rt = out.refresh_token;
                    }
                    if out.id_token.is_some() {
                        new_idt = out.id_token;
                    }
                    new_exp = out.expiry_timestamp;
                    if out.email.is_some() {
                        new_email = out.email;
                    }
                    for (k, v) in out.meta_updates {
                        new_meta.insert(k, v);
                    }
                }
                Ok(None) => {}
                Err((status, msg, mark_st)) => {
                    if let Some(st) = mark_st {
                        mark_account_status_err(&coord, &id, st, &msg);
                    }
                    return err_json(status, msg);
                }
            }
        }
    }

    let quota_detail = if let Some(d) = quota_detail_opt {
        d
    } else {
        match fetch_platform_quota_detailed(
            &coord,
            platform,
            relay.as_ref(),
            &landing,
            &iso,
            new_at.as_deref(),
            &new_meta,
        )
        .await
        {
            Ok(d) => d,
            Err(OAuthError::Revoked(msg)) => {
                mark_account_status_err(&coord, &id, "revoked", &msg);
                return err_json(StatusCode::UNAUTHORIZED, msg);
            }
            Err(OAuthError::RateLimited(msg)) => {
                return err_json(StatusCode::TOO_MANY_REQUESTS, msg);
            }
            Err(e) => {
                let msg = e.to_string();
                mark_account_status_err(&coord, &id, "valid", &msg);
                return err_json(StatusCode::BAD_GATEWAY, msg);
            }
        }
    };

    if let Some(em) = quota_detail.email {
        new_email = Some(em);
    }
    if let Some(login) = quota_detail.github_login {
        new_meta.insert("github_login".to_string(), login);
    }
    let quota_snap = quota_detail.quota;
    let is_banned = quota_detail.banned;
    let ban_reason = quota_detail.ban_reason;
    let refreshed_display_name = quota_detail.display_name;

    let (dto, updated_acct_opt) = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let mut updated_clone = None;
        if let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) {
            acct.access_token = new_at;
            if new_rt.is_some() {
                acct.refresh_token = new_rt;
            }
            if new_idt.is_some() {
                acct.id_token = new_idt;
            }
            if new_exp > 0 {
                acct.expiry_timestamp = new_exp;
            }
            if let Some(em) = new_email {
                acct.email = em;
            }
            if refreshed_display_name.is_some() {
                acct.display_name = refreshed_display_name;
            }
            acct.provider_meta = new_meta;
            let has_verified_quota = quota_snap.is_some();
            if let Some(q) = quota_snap {
                if q.plan_tier.is_some() {
                    acct.plan_tier = q.plan_tier.clone();
                }
                acct.quota = Some(q);
            }
            if is_banned {
                acct.status = "banned".to_string();
                acct.last_error = ban_reason
                    .map(|m| HubEventLogger::redact_secrets(&m))
                    .or_else(|| Some("上游返回账号已封禁 (BANNED)".to_string()));
            } else if has_verified_quota || !acct.status.eq_ignore_ascii_case("banned") {
                acct.status = "valid".to_string();
                acct.last_error = None;
            }
            acct.last_refreshed_at = Some(Local::now().fixed_offset());
            let refreshed_email = acct.email.clone();
            let _ = crate::accounts_api::deduplicate_accounts_locked(&mut d.accounts);
            updated_clone = d
                .accounts
                .iter()
                .find(|a| a.id == id)
                .or_else(|| {
                    d.accounts.iter().find(|a| {
                        normalize_platform_id(&a.platform) == Some(platform)
                            && a.email.eq_ignore_ascii_case(&refreshed_email)
                    })
                })
                .cloned();
            let _ = coord.store.save(&d);
        }
        let target_id = updated_clone
            .as_ref()
            .map(|a| a.id.clone())
            .unwrap_or_else(|| id.clone());
        let pool = coord.build_platform_pool_summary(&d, platform);
        (
            pool.accounts.into_iter().find(|a| a.id == target_id).unwrap_or_default(),
            updated_clone,
        )
    };

    // 3. 若发生 RT/AT 轮换且该号正是本机激活号，立即原子回写本机凭据文件防客户端撞车
    let synced_local = if let Some(ref updated) = updated_acct_opt {
        sync_rotated_token_to_local_disk_if_active(
            &coord,
            platform,
            updated,
            orig_rt.as_deref(),
            orig_at.as_deref(),
        )
    } else {
        false
    };

    coord.bump_revision();
    ok_json(json!({
        "ok": true,
        "nodeName": landing.name,
        "lazyReusedToken": lazy_reused,
        "syncedLocalDisk": synced_local,
        "account": dto,
    }))
}

fn mark_account_status_err(coord: &HubCoordinator, id: &str, status: &str, msg: &str) {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) {
        if !(acct.status.eq_ignore_ascii_case("banned") && status.eq_ignore_ascii_case("valid")) {
            acct.status = status.to_string();
        }
        acct.last_error = Some(HubEventLogger::redact_secrets(msg));
        let _ = coord.store.save(&d);
    }
    coord.bump_revision();
}

// ==================== 7. 一键切号（原子写凭据 + 席位绑定同步 + 可选新开专线终端/隔离目录） ====================

pub async fn api_switch_platform_account(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath((raw_platform, id)): AxumPath<(String, String)>,
    Json(req): Json<AccountSwitchRequest>,
) -> ApiResult {
    let platform = match require_platform(&raw_platform) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if platform == PLATFORM_ANTIGRAVITY {
        return crate::accounts_api::api_switch_agy_account(State(coord), AxumPath(id), Json(req)).await;
    }

    let _switch_guard = coord.switch_lock.lock().await;
    let _acct_guard = coord.account_refresh_lock(&id).lock_owned().await;
    let sync_seat_node = req.sync_seat_node.unwrap_or(true);
    let reset_usage_anchor = req.reset_usage_anchor.unwrap_or(false);
    let launch_terminal = req.launch_terminal.unwrap_or(false) || req.auto_restart.unwrap_or(false);
    let close_running_app = req.close_running_app.unwrap_or(false);
    let isolated_home = req.isolated_home.unwrap_or(false)
        && matches!(platform, PLATFORM_GEMINI_CLI | PLATFORM_COPILOT);

    let mut target_acct = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(a) = d.accounts.iter().find(|a| a.id == id).cloned() else {
            return err_json(StatusCode::NOT_FOUND, "未找到指定账号");
        };
        a
    };
    if !target_acct.auth_mode.eq_ignore_ascii_case("api_key") {
        let _ = try_absorb_fresher_local_cred(&coord, platform, &mut target_acct);
    }

    if target_acct.status.eq_ignore_ascii_case("banned") {
        return err_json(
            StatusCode::FORBIDDEN,
            format!(
                "安全拦截：{} 账号 ({}) 已被上游标记为封禁 (BANNED)，已锁定切号防止误切",
                platform_display_name(platform),
                target_acct.email
            ),
        );
    }

    let seat_id = platform_primary_seat_id(platform);
    let force_switch = req.force_switch.unwrap_or(false);
    let has_explicit_acct_node = target_acct
        .bound_node_id
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let (mut landing, mut relay, iso) =
        match resolve_route_for_seat(&coord, seat_id, target_acct.bound_node_id.as_deref()) {
            Ok(r) => r,
            Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
        };

    let mut steps: Vec<Value> = Vec::new();
    let mut auto_failover_node_id: Option<String> = None;
    let mut auto_failover_from_name: Option<String> = None;
    if !has_explicit_acct_node
        && relay.is_none()
        && landing.protocol != aph_core::ProxyProtocol::DIRECT_PHYSICAL
        && (!landing.enabled || landing.status.eq_ignore_ascii_case("offline"))
    {
        let fallback_opt = {
            let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            let seat_ref = d.seats.iter().find(|s| s.id.eq_ignore_ascii_case(seat_id));
            crate::accounts_api::select_healthy_fallback_node_for_seat(&d, seat_ref, &landing)
        };
        if let Some(healthy) = fallback_opt {
            let old_name = landing.name.clone();
            auto_failover_node_id = Some(healthy.id.clone());
            auto_failover_from_name = Some(old_name.clone());
            steps.push(json!({
                "step": "route_failover",
                "ok": true,
                "detail": format!("原席位节点「{old_name}」离线，已自动切换至可用节点「{}」", healthy.name)
            }));
            landing = healthy;
            relay = None;
        }
    }

    let now_ts = Utc::now().timestamp();
    let mut refresh_warning: Option<String> = None;

    // 若为 OAuth 模式且 Access Token 已过期或不足 3 分钟，切号前先走专属节点续期；失败绝不静默写入已过期死 Token
    if !target_acct.auth_mode.eq_ignore_ascii_case("api_key") {
        let existing_at_missing = target_acct
            .access_token
            .as_deref()
            .map(str::trim)
            .is_none_or(|s| s.is_empty());
        let token_already_expired =
            existing_at_missing || (target_acct.expiry_timestamp > 0 && target_acct.expiry_timestamp <= now_ts);
        let needs_refresh = existing_at_missing
            || (target_acct.expiry_timestamp > 0 && target_acct.expiry_timestamp <= now_ts + 180);
        if needs_refresh {
            if let Some(ref rt) = target_acct.refresh_token.clone().filter(|s| !s.trim().is_empty()) {
                let refresh_err: Option<String> = match platform {
                    PLATFORM_CODEX => {
                        match refresh_codex_access_token(&coord.connector, relay.as_ref(), &landing, &iso, rt, None).await {
                            Ok(tok) => {
                                target_acct.access_token = Some(tok.access_token);
                                if tok.refresh_token.is_some() {
                                    target_acct.refresh_token = tok.refresh_token;
                                }
                                if tok.id_token.is_some() {
                                    target_acct.id_token = tok.id_token;
                                }
                                target_acct.expiry_timestamp = now_ts + tok.expires_in;
                                steps.push(json!({ "step": "refresh", "ok": true, "detail": format!("已通过「{}」续期 Codex Token", landing.name) }));
                                None
                            }
                            Err(e) => Some(e.to_string()),
                        }
                    }
                    PLATFORM_CLAUDE => {
                        match refresh_claude_access_token(&coord.connector, relay.as_ref(), &landing, &iso, rt, None).await {
                            Ok((tok, _, _)) => {
                                target_acct.access_token = Some(tok.access_token);
                                if tok.refresh_token.is_some() {
                                    target_acct.refresh_token = tok.refresh_token;
                                }
                                target_acct.expiry_timestamp = now_ts + tok.expires_in;
                                steps.push(json!({ "step": "refresh", "ok": true, "detail": format!("已通过「{}」续期 Claude Token", landing.name) }));
                                None
                            }
                            Err(e) => Some(e.to_string()),
                        }
                    }
                    PLATFORM_GEMINI_CLI => {
                        let pref_aud = target_acct
                            .id_token
                            .as_deref()
                            .and_then(decode_jwt_aud_unverified);
                        match resolve_gemini_cli_oauth_candidates(&coord, pref_aud.as_deref()) {
                            Ok(cands) => {
                                match refresh_token_auto_match_with_cache(
                                    &coord,
                                    relay.as_ref(),
                                    &landing,
                                    &iso,
                                    &cands,
                                    rt,
                                    false,
                                )
                                .await
                                {
                                    Ok((tok, _)) => {
                                        target_acct.access_token = Some(tok.access_token);
                                        if tok.refresh_token.is_some() {
                                            target_acct.refresh_token = tok.refresh_token;
                                        }
                                        if tok.id_token.is_some() {
                                            target_acct.id_token = tok.id_token;
                                        }
                                        target_acct.expiry_timestamp = now_ts + tok.expires_in;
                                        steps.push(json!({ "step": "refresh", "ok": true, "detail": format!("已通过「{}」续期 Google Token", landing.name) }));
                                        None
                                    }
                                    Err(e) => Some(e.to_string()),
                                }
                            }
                            Err(e) => Some(e.to_string()),
                        }
                    }
                    PLATFORM_KIRO => {
                        let reg = target_acct.provider_meta.get("idc_region").map(String::as_str);
                        let cid = target_acct.extra_secret_field("kiro_client_id");
                        let csec = target_acct.extra_secret_field("kiro_client_secret");
                        match refresh_kiro_access_token(
                            &coord.connector,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            rt,
                            reg,
                            cid.as_deref(),
                            csec.as_deref(),
                            None,
                        )
                        .await
                        {
                            Ok((at, rt_new, exp_in)) => {
                                target_acct.access_token = Some(at);
                                if rt_new.is_some() {
                                    target_acct.refresh_token = rt_new;
                                }
                                target_acct.expiry_timestamp = now_ts + exp_in;
                                steps.push(json!({ "step": "refresh", "ok": true, "detail": format!("已通过「{}」续期 Kiro Token", landing.name) }));
                                None
                            }
                            Err(e) => Some(e.to_string()),
                        }
                    }
                    PLATFORM_CODEBUDDY => {
                        let reg = normalize_codebuddy_region(
                            target_acct.provider_meta.get("region_edition").map(String::as_str),
                        );
                        match refresh_codebuddy_access_token(
                            &coord.connector,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            &reg,
                            rt,
                        )
                        .await
                        {
                            Ok(tok) => {
                                target_acct.access_token = Some(tok.access_token);
                                if tok.refresh_token.is_some() {
                                    target_acct.refresh_token = tok.refresh_token;
                                }
                                target_acct.expiry_timestamp = tok.expiry_timestamp;
                                steps.push(json!({ "step": "refresh", "ok": true, "detail": format!("已通过「{}」续期 CodeBuddy Token", landing.name) }));
                                None
                            }
                            Err(e) => Some(e.to_string()),
                        }
                    }
                    _ => None,
                };

                if let Some(err_str) = refresh_err {
                    let safe_err = HubEventLogger::redact_secrets(&err_str);
                    let err_low = safe_err.to_ascii_lowercase();
                    let is_revoked = err_low.contains("invalid_grant")
                        || err_low.contains("revoked")
                        || safe_err.contains("失效")
                        || safe_err.contains("吊销");
                    if is_revoked && !force_switch {
                        return err_json(
                            StatusCode::UNAUTHORIZED,
                            format!(
                                "切号已保护中止：{} 登录凭据已失效（{safe_err}），请重新授权",
                                platform_display_name(platform)
                            ),
                        );
                    }
                    if token_already_expired && !force_switch {
                        return err_json(
                            StatusCode::BAD_GATEWAY,
                            format!(
                                "目标出口线路「{}」连接失败，无法续期已过期的 {} 登录令牌（{safe_err}）；请先在「独立线路池」切换可用在线节点或为该节点配置前置中转后再试",
                                landing.name,
                                platform_display_name(platform)
                            ),
                        );
                    }
                    let warn_detail = format!(
                        "经「{}」预续期遇线路异常（{safe_err}），暂用剩余有效期内令牌切号，请检查节点连通性",
                        landing.name
                    );
                    steps.push(json!({ "step": "refresh", "ok": false, "detail": warn_detail }));
                    refresh_warning = Some(warn_detail);
                }
            }
        }
    }

    // Cursor / Windsurf / Trae / CodeBuddy 写本地库前若用户勾选安全关闭，仅关闭目标 IDE 进程释放文件锁（绝不触碰其他进程）
    if close_running_app
        && coord.custom_user_home.is_none()
        && matches!(
            platform,
            PLATFORM_CURSOR | PLATFORM_WINDSURF | PLATFORM_TRAE | PLATFORM_CODEBUDDY
        )
    {
        let targets: &[&str] = match platform {
            PLATFORM_CURSOR => &["cursor.exe", "cursor"],
            PLATFORM_WINDSURF => &["windsurf.exe", "windsurf"],
            PLATFORM_TRAE => &["trae.exe", "trae", "trae cn.exe"],
            PLATFORM_CODEBUDDY => &["codebuddy.exe", "codebuddy", "codebuddy cn.exe"],
            _ => &[],
        };
        let mut sys = sysinfo::System::new();
        sys.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::All,
            true,
            sysinfo::ProcessRefreshKind::nothing(),
        );
        let mut killed = 0usize;
        for proc in sys.processes().values() {
            let name = proc.name().to_string_lossy().to_ascii_lowercase();
            if targets.iter().any(|t| *t == name) {
                if proc.kill() {
                    killed += 1;
                }
            }
        }
        if killed > 0 {
            tokio::time::sleep(Duration::from_millis(600)).await;
            steps.push(json!({
                "step": "close_ide",
                "ok": true,
                "detail": format!("已安全关闭 {killed} 个 {} 进程释放本地数据库文件锁", platform_display_name(platform))
            }));
        }
    }

    // 写入本地凭据（或准备 Gemini CLI / VS Code 隔离目录）
    let write_keyring = coord.custom_user_home.is_none();
    let hub_dir = coord
        .store
        .state_path()
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(aph_core::default_hub_home_dir);
    let mut isolated_profile_path: Option<String> = None;
    let written_targets = if isolated_home && platform == PLATFORM_GEMINI_CLI {
        match prepare_isolated_gemini_cli_home(&target_acct, &hub_dir) {
            Ok(p) => {
                let ps = p.to_string_lossy().into_owned();
                isolated_profile_path = Some(ps.clone());
                steps.push(json!({ "step": "write", "ok": true, "detail": format!("已准备隔离目录 GEMINI_CLI_HOME={ps}") }));
                vec![ps]
            }
            Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e),
        }
    } else {
        if isolated_home && platform == PLATFORM_COPILOT {
            if let Ok(p) = prepare_isolated_vscode_profile(&target_acct.id, Some(&hub_dir)) {
                let ps = p.to_string_lossy().into_owned();
                isolated_profile_path = Some(ps.clone());
                steps.push(json!({ "step": "profile", "ok": true, "detail": format!("已准备 VS Code 隔离目录 --user-data-dir={ps}") }));
            }
        }
        let res = match platform {
            PLATFORM_CODEX => write_local_codex_credential(&target_acct, coord.custom_user_home.as_deref()),
            PLATFORM_CLAUDE => write_local_claude_credential(&target_acct, coord.custom_user_home.as_deref(), write_keyring),
            PLATFORM_GEMINI_CLI => write_local_gemini_cli_credential(&target_acct, coord.custom_user_home.as_deref()),
            PLATFORM_CURSOR => {
                let at = target_acct
                    .access_token
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "该 Cursor 账号缺少 Access Token".to_string());
                match at {
                    Ok(tok) => write_local_cursor_credential(
                        tok,
                        target_acct.refresh_token.as_deref(),
                        &target_acct.email,
                        target_acct.provider_meta.get("auth_id").map(String::as_str),
                        target_acct.plan_tier.as_deref(),
                        coord.custom_user_home.as_deref(),
                    ),
                    Err(e) => Err(e),
                }
            }
            PLATFORM_COPILOT => {
                let tok = target_acct
                    .access_token
                    .as_deref()
                    .or(target_acct.refresh_token.as_deref())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "该 Copilot 账号缺少 GitHub OAuth Token".to_string());
                let login = target_acct
                    .provider_meta
                    .get("github_login")
                    .map(String::as_str)
                    .unwrap_or(&target_acct.email);
                match tok {
                    Ok(t) => write_local_copilot_credential(login, t, coord.custom_user_home.as_deref()),
                    Err(e) => Err(e),
                }
            }
            PLATFORM_KIRO => {
                let at = target_acct
                    .access_token
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "该 Kiro 账号缺少 Access Token".to_string());
                let cid = target_acct.extra_secret_field("kiro_client_id");
                let csec = target_acct.extra_secret_field("kiro_client_secret");
                match at {
                    Ok(tok) => write_local_kiro_credential(
                        tok,
                        target_acct.refresh_token.as_deref(),
                        target_acct.expiry_timestamp,
                        &target_acct.provider_meta,
                        cid.as_deref(),
                        csec.as_deref(),
                        coord.custom_user_home.as_deref(),
                    ),
                    Err(e) => Err(e),
                }
            }
            PLATFORM_WINDSURF => {
                let key = target_acct
                    .extra_secret_field("windsurf_api_key")
                    .or_else(|| target_acct.api_key_secret())
                    .or_else(|| target_acct.access_token.clone())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "该 Windsurf 账号缺少有效 sk-ws- API Key".to_string());
                match key {
                    Ok(k) => write_local_windsurf_credential(
                        &k,
                        &target_acct.email,
                        target_acct.display_name.as_deref(),
                        target_acct
                            .provider_meta
                            .get("api_base_url")
                            .or_else(|| target_acct.provider_meta.get("api_server_url"))
                            .map(String::as_str),
                        coord.custom_user_home.as_deref(),
                    ),
                    Err(e) => Err(e),
                }
            }
            PLATFORM_ZED => {
                let uid = target_acct
                    .provider_meta
                    .get("zed_user_id")
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "该 Zed 账号缺少 user_id 元数据".to_string());
                let tok = target_acct
                    .access_token
                    .as_deref()
                    .or(target_acct.refresh_token.as_deref())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "该 Zed 账号缺少 Access Token".to_string());
                match (uid, tok) {
                    (Ok(u), Ok(t)) => write_local_zed_credential(u, t, coord.custom_user_home.as_deref()),
                    (Err(e), _) | (_, Err(e)) => Err(e),
                }
            }
            PLATFORM_TRAE => {
                let tok = target_acct
                    .access_token
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "该 Trae 账号缺少 Access Token".to_string());
                let reg = normalize_trae_region(
                    target_acct.provider_meta.get("region_edition").map(String::as_str),
                );
                match tok {
                    Ok(t) => write_local_trae_credential(
                        t,
                        target_acct.refresh_token.as_deref(),
                        &target_acct.email,
                        &reg,
                        &target_acct.provider_meta,
                        coord.custom_user_home.as_deref(),
                    ),
                    Err(e) => Err(e),
                }
            }
            PLATFORM_CODEBUDDY => {
                let tok = target_acct
                    .access_token
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "该 CodeBuddy 账号缺少 Access Token".to_string());
                let reg = normalize_codebuddy_region(
                    target_acct.provider_meta.get("region_edition").map(String::as_str),
                );
                match tok {
                    Ok(t) => write_local_codebuddy_credential(
                        t,
                        target_acct.refresh_token.as_deref(),
                        &target_acct.email,
                        &reg,
                        target_acct.expiry_timestamp,
                        &target_acct.provider_meta,
                        coord.custom_user_home.as_deref(),
                    ),
                    Err(e) => Err(e),
                }
            }
            p if is_generic_cli_api_key_platform(p) => {
                if target_acct.api_key_secret().is_none()
                    && target_acct
                        .access_token
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                {
                    Err("该 CLI 档案缺少有效 API Key".to_string())
                } else {
                    Ok(vec!["Vault 加密激活态（终端按需一次性脚本注入，不落盘明文）".to_string()])
                }
            }
            _ => Err("不支持的平台".to_string()),
        };
        match res {
            Ok(t) => {
                steps.push(json!({ "step": "write", "ok": true, "detail": format!("已切换凭据：{}", t.join(" + ")) }));
                t
            }
            Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, format!("写入凭据失败：{e}")),
        }
    };

    // 同步席位绑定线路与重置统计锚点（Phase 4 通用 CLI 同时切换 Vault 唯一激活标记）
    let launch_seat_opt = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if is_generic_cli_api_key_platform(platform) {
            for sibling in d.accounts.iter_mut() {
                if normalize_platform_id(&sibling.platform) == Some(platform) {
                    sibling.provider_meta.remove("active_profile");
                }
            }
        }
        if let Some(a) = d.accounts.iter_mut().find(|a| a.id == id) {
            a.access_token = target_acct.access_token.clone();
            a.refresh_token = target_acct.refresh_token.clone();
            a.id_token = target_acct.id_token.clone();
            a.expiry_timestamp = target_acct.expiry_timestamp;
            a.last_switched_at = Some(Local::now().fixed_offset());
            if is_generic_cli_api_key_platform(platform) {
                a.provider_meta
                    .insert("active_profile".to_string(), "true".to_string());
            }
        }
        if reset_usage_anchor {
            let mut rule = d
                .quota_settings
                .get_seat_rule(seat_id)
                .cloned()
                .unwrap_or_else(SeatQuotaRule::default);
            rule.reset_since = Some(utc_now_fixed());
            d.quota_settings.set_seat_rule(seat_id, rule);
        }
        let mut seat_clone = None;
        if let Some(seat) = d.seats.iter_mut().find(|s| s.id.eq_ignore_ascii_case(seat_id)) {
            if sync_seat_node {
                if let Some(ref bn) = target_acct.bound_node_id {
                    if !bn.trim().is_empty() {
                        seat.bound_node_id = Some(bn.clone());
                    }
                } else if let Some(ref failover_id) = auto_failover_node_id {
                    seat.bound_node_id = Some(failover_id.clone());
                    seat.relay_node_id = None;
                }
            }
            if launch_terminal && !seat.enabled {
                seat.enabled = true;
            }
            seat_clone = Some(seat.clone());
        }
        let _ = coord.store.save(&d);
        if !coord.is_verify_only {
            let eff = build_effective_seats(&d);
            coord.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
        }
        seat_clone
    };

    // 可选：新开专线终端
    let mut launched = false;
    let mut launch_msg = format!(
        "已切换 {} 激活账号至 {}",
        platform_display_name(platform),
        target_acct.email
    );
    if launch_terminal || isolated_home {
        if let Some(ref seat) = launch_seat_opt {
            let exit_tz = if iso.align_exit_timezone_on_launch {
                landing.purity.as_ref().and_then(|p| p.exit_timezone.as_deref())
            } else {
                None
            };
            let cli_env = build_cli_profile_env_vars(platform, &target_acct).or_else(|| {
                if !target_acct.auth_mode.eq_ignore_ascii_case("api_key") {
                    return None;
                }
                let base_url = target_acct
                    .provider_meta
                    .get("api_base_url")
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                if platform == PLATFORM_CODEX {
                    let mut m = BTreeMap::new();
                    m.insert("OPENAI_BASE_URL".to_string(), base_url.to_string());
                    Some((m, format!("已挂载 Codex 自定义中转端点 -> {base_url}")))
                } else if platform == PLATFORM_GEMINI_CLI {
                    let mut m = BTreeMap::new();
                    m.insert("GOOGLE_GEMINI_BASE_URL".to_string(), base_url.to_string());
                    if let Some(model) = target_acct
                        .provider_meta
                        .get("model_override")
                        .map(String::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        m.insert("GEMINI_MODEL".to_string(), model.to_string());
                    }
                    Some((m, format!("已挂载 Gemini CLI 自定义中转端点 -> {base_url}")))
                } else {
                    None
                }
            });
            let (ok, msg) = coord.takeover_service.launch_with_proxy_and_env(
                seat,
                isolated_profile_path.as_deref(),
                None,
                None,
                iso.inject_web_rtc_guard,
                exit_tz,
                cli_env.as_ref().map(|(m, _)| m),
                cli_env.as_ref().map(|(_, b)| b.as_str()),
            );
            launched = ok;
            launch_msg = msg.clone();
            steps.push(json!({ "step": "launch", "ok": ok, "detail": msg }));
        }
    }

    coord.invalidate_local_cred_cache();
    coord.bump_revision();
    HubEventLogger::default_logger().info(
        "ACCOUNT",
        format!(
            "已完成 {} 切号至 {}（出口={} · 终端拉起={}）",
            platform_display_name(platform),
            target_acct.email,
            landing.name,
            launched
        ),
    );
    let pool = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        coord.build_platform_pool_summary(&d, platform)
    };
    let final_message = if let Some(ref old_name) = auto_failover_from_name {
        format!(
            "⚠ 原席位线路「{old_name}」连接超时离线，已自动切换至在线线路「{}」；{launch_msg}",
            landing.name
        )
    } else {
        launch_msg
    };
    let warning_msg = auto_failover_from_name
        .as_ref()
        .map(|old_name| {
            format!(
                "原席位线路「{old_name}」处于离线状态，已自动容灾切换至「{}」",
                landing.name
            )
        })
        .or(refresh_warning);

    ok_json(json!({
        "ok": true,
        "switchedEmail": target_acct.email,
        "nodeName": landing.name,
        "failoverFrom": auto_failover_from_name,
        "warning": warning_msg,
        "writtenTargets": written_targets,
        "launched": launched,
        "message": final_message,
        "steps": steps,
        "accounts": pool.accounts,
    }))
}

// ==================== 8. 统一 OAuth PKCE & Codex Device Code 授权流 ====================

async fn bind_loopback_for_platform(
    fixed_port: Option<u16>,
    callback_path: &str,
) -> Result<(Option<TcpListener>, Option<TcpListener>, u16, String), String> {
    if let Some(p) = fixed_port {
        let v4 = crate::server::bind_exclusive_loopback(p).map_err(|_| {
            format!(
                "本地回调端口 {p} 已被占用（可能正在运行 codex login）。请关闭占用进程，或直接使用右侧「Device Code 授权」（无需本地端口）。"
            )
        })?;
        let v6 = crate::server::bind_exclusive_loopback_v6(p).ok();
        return Ok((Some(v4), v6, p, format!("http://localhost:{p}{callback_path}")));
    }

    let (first, is_v6) = match crate::server::bind_exclusive_loopback_v6(0) {
        Ok(l) => (l, true),
        Err(_) => (
            crate::server::bind_exclusive_loopback(0)
                .map_err(|e| format!("绑定本地 OAuth 环回监听失败: {e}"))?,
            false,
        ),
    };
    let port = first.local_addr().map_err(|e| e.to_string())?.port();
    let other = if is_v6 {
        crate::server::bind_exclusive_loopback(port).ok()
    } else {
        crate::server::bind_exclusive_loopback_v6(port).ok()
    };
    let (v4, v6) = if is_v6 { (other, Some(first)) } else { (Some(first), other) };
    let host = match (v4.is_some(), v6.is_some()) {
        (true, true) => "localhost",
        (true, false) => "127.0.0.1",
        (false, true) => "[::1]",
        (false, false) => return Err("无法绑定本地 OAuth 环回端口".to_string()),
    };
    Ok((v4, v6, port, format!("http://{host}:{port}{callback_path}")))
}

fn mark_multi_oauth_error(coord: &HubCoordinator, sid: &str, msg: &str) {
    let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rec) = sessions.get_mut(sid) {
        if rec.status != "completed" && rec.status != "cancelled" {
            rec.status = "error".to_string();
            rec.message = Some(msg.to_string());
            rec.cancel_token.cancel();
        }
    }
}

async fn complete_platform_oauth_exchange(
    coord: Arc<HubCoordinator>,
    session_id: String,
    code: String,
    provided_state: Option<String>,
    override_verifier: Option<String>,
    override_redirect_uri: Option<String>,
) -> Result<aph_core::AccountPublicDto, String> {
    let (platform, expected_state, redirect_uri, code_verifier, bound_node_id, label, region_hint, oauth_client_id) = {
        let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rec) = sessions.get_mut(&session_id) else {
            return Err("OAuth 授权会话不存在或已过期".to_string());
        };
        if rec.status == "cancelled" {
            return Err("该授权会话已取消".to_string());
        }
        if rec.status == "completed" {
            if let Some(acct) = rec.account.clone() {
                return Ok(acct);
            }
        }
        if rec.status == "exchanging" {
            return Err("正在换取 Token 中，请勿重复提交".to_string());
        }
        if let Some(ref st) = provided_state {
            if !rec.state_token.is_empty() && st != &rec.state_token {
                rec.status = "error".to_string();
                rec.message = Some("CSRF state 校验失败".to_string());
                rec.cancel_token.cancel();
                return Err("CSRF state 校验失败，请重新发起授权".to_string());
            }
        }
        rec.status = "exchanging".to_string();
        rec.message = Some("已收到授权回调，正在经专属出口线路换取 Token 并同步配额...".to_string());
        (
            rec.platform.clone(),
            rec.state_token.clone(),
            override_redirect_uri.unwrap_or_else(|| rec.redirect_uri.clone()),
            override_verifier.or_else(|| rec.code_verifier.clone()).unwrap_or_default(),
            rec.bound_node_id.clone(),
            rec.label.clone(),
            rec.device_auth_id.clone(),
            rec.oauth_client_id.clone(),
        )
    };

    let seat_id = platform_primary_seat_id(&platform);
    let res: Result<(ManagedAccount, String), String> = async {
        let (landing, relay, iso) = resolve_route_for_seat(&coord, seat_id, bound_node_id.as_deref())?;
        let now_ts = Utc::now().timestamp();
        let mut meta = BTreeMap::new();

        let (email, display_name, rt, at, idt, exp, mut plan_tier, src) = match platform.as_str() {
            PLATFORM_CODEX => {
                let tok = exchange_codex_auth_code(
                    &coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &code,
                    &redirect_uri,
                    &code_verifier,
                    None,
                )
                .await
                .map_err(|e| e.to_string())?;
                let claims = extract_codex_jwt_claims(tok.id_token.as_deref(), Some(&tok.access_token));
                if let Some(aid) = claims.chatgpt_account_id {
                    meta.insert("chatgpt_account_id".to_string(), aid);
                }
                if let Some(until) = claims.subscription_active_until {
                    meta.insert("subscription_active_until".to_string(), until);
                }
                let src = if redirect_uri == CODEX_DEVICE_REDIRECT_URI {
                    "device_code"
                } else {
                    "oauth"
                };
                (
                    claims.email.unwrap_or_else(|| format!("codex-{}@openai.local", new_short_hex(6))),
                    claims.name,
                    tok.refresh_token,
                    Some(tok.access_token),
                    tok.id_token,
                    now_ts + tok.expires_in,
                    claims.plan_type,
                    src.to_string(),
                )
            }
            PLATFORM_CLAUDE => {
                let (tok, em, org) = exchange_claude_auth_code(
                    &coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &code,
                    &expected_state,
                    &redirect_uri,
                    &code_verifier,
                    None,
                )
                .await
                .map_err(|e| e.to_string())?;
                if let Some(o) = org {
                    meta.insert("org_uuid".to_string(), o);
                }
                (
                    em.unwrap_or_else(|| format!("claude-{}@anthropic.local", new_short_hex(6))),
                    None,
                    tok.refresh_token,
                    Some(tok.access_token),
                    None,
                    now_ts + tok.expires_in,
                    None,
                    "oauth".to_string(),
                )
            }
            PLATFORM_GEMINI_CLI => {
                let cands = resolve_gemini_cli_oauth_candidates(&coord, Some(&oauth_client_id))
                    .map_err(|e| e.to_string())?;
                let (tok, cfg) = exchange_code_auto_match_with_cache(
                    &coord,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &cands,
                    &code,
                    &redirect_uri,
                    false,
                )
                .await
                .map_err(|e| e.to_string())?;
                let jwt_hint = tok.id_token.as_deref().and_then(decode_jwt_email_unverified);
                let ui = fetch_google_userinfo(
                    &coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &cfg,
                    &tok.access_token,
                )
                .await
                .ok();
                let email = ui
                    .as_ref()
                    .map(|u| u.email.clone())
                    .or_else(|| jwt_hint.as_ref().map(|(e, _)| e.clone()))
                    .unwrap_or_else(|| format!("gemini-{}@google.local", new_short_hex(6)));
                let name = ui.and_then(|u| u.display_name).or_else(|| jwt_hint.and_then(|(_, n)| n));
                (
                    email,
                    name,
                    tok.refresh_token,
                    Some(tok.access_token),
                    tok.id_token,
                    now_ts + tok.expires_in,
                    None,
                    "oauth".to_string(),
                )
            }
            PLATFORM_WINDSURF => {
                let reg_user = register_windsurf_user_over_node(
                    &coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &code,
                )
                .await
                .map_err(|e| e.to_string())?;
                meta.insert("api_server_url".to_string(), reg_user.api_server_url);
                let em = reg_user
                    .email
                    .unwrap_or_else(|| format!("windsurf-{}@windsurf.ai", new_short_hex(6)));
                (
                    em,
                    reg_user.name,
                    Some(reg_user.api_key.clone()),
                    Some(reg_user.api_key),
                    None,
                    0,
                    None,
                    "oauth".to_string(),
                )
            }
            PLATFORM_ZED => {
                let uid = provided_state
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "Zed RSA 回调缺少 user_id".to_string())?;
                let plain_token = decrypt_zed_access_token(&code_verifier, &code)?;
                meta.insert("zed_user_id".to_string(), uid.clone());
                (
                    format!("zed-{uid}"),
                    None,
                    Some(plain_token.clone()),
                    Some(plain_token),
                    None,
                    0,
                    None,
                    "oauth".to_string(),
                )
            }
            PLATFORM_TRAE => {
                let reg = normalize_trae_region(region_hint.as_deref());
                let tok = exchange_trae_oauth_code_over_node(
                    &coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &reg,
                    &code,
                    &redirect_uri,
                    &code_verifier,
                )
                .await
                .map_err(|e| e.to_string())?;
                meta.insert("region_edition".to_string(), tok.region.clone());
                if let Some(uid) = tok.user_id {
                    meta.insert("trae_user_id".to_string(), uid);
                }
                let em = tok
                    .email
                    .unwrap_or_else(|| format!("trae-{}-{}@trae.local", tok.region, new_short_hex(6)));
                (
                    em,
                    tok.display_name,
                    tok.refresh_token,
                    Some(tok.access_token),
                    None,
                    tok.expiry_timestamp,
                    None,
                    "oauth".to_string(),
                )
            }
            _ => return Err("该平台不支持此 OAuth 换码路径".to_string()),
        };

        let detail = fetch_platform_quota_detailed(
            &coord,
            &platform,
            relay.as_ref(),
            &landing,
            &iso,
            at.as_deref(),
            &meta,
        )
        .await
        .ok();
        let quota_snap = detail.as_ref().and_then(|d| d.quota.clone());
        if let Some(qt) = quota_snap.as_ref().and_then(|q| q.plan_tier.clone()) {
            plan_tier = Some(qt);
        }
        let final_email = detail
            .as_ref()
            .and_then(|d| d.email.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(email);
        let final_name = detail
            .as_ref()
            .and_then(|d| d.display_name.clone())
            .or(display_name);

        let mut acct = ManagedAccount {
            id: format!("acct_{}", new_short_hex(8)),
            platform: platform.clone(),
            email: final_email,
            display_name: final_name,
            label,
            source: src,
            auth_mode: "oauth".to_string(),
            provider_meta: meta,
            plan_tier,
            quota: quota_snap,
            refresh_token: rt,
            access_token: at.clone(),
            id_token: idt,
            expiry_timestamp: exp,
            bound_node_id,
            status: "valid".to_string(),
            last_refreshed_at: Some(Local::now().fixed_offset()),
            ..ManagedAccount::default()
        };
        if platform == PLATFORM_WINDSURF {
            if let Some(ref k) = at {
                acct.set_extra_secret_field("windsurf_api_key", Some(k.clone()));
            }
        }
        Ok((acct, landing.name))
    }
    .await;

    match res {
        Ok((incoming, landing_name)) => {
            let dto = {
                let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                let saved = upsert_account_locked(&mut d.accounts, incoming);
                let _ = coord.store.save(&d);
                let pool = coord.build_platform_pool_summary(&d, &platform);
                pool.accounts
                    .into_iter()
                    .find(|a| a.id == saved.id)
                    .unwrap_or_else(|| saved.to_public_dto(None, None))
            };
            {
                let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rec) = sessions.get_mut(&session_id) {
                    rec.status = "completed".to_string();
                    rec.message = Some(format!(
                        "授权成功：已通过「{landing_name}」加密入库 {}",
                        dto.email
                    ));
                    rec.account = Some(dto.clone());
                    rec.cancel_token.cancel();
                }
            }
            coord.bump_revision();
            HubEventLogger::default_logger().info(
                "ACCOUNT",
                format!(
                    "{} OAuth 授权入库成功：{}（出口={landing_name}）",
                    platform_display_name(&platform),
                    dto.email
                ),
            );
            Ok(dto)
        }
        Err(e) => {
            mark_multi_oauth_error(&coord, &session_id, &e);
            Err(e)
        }
    }
}

pub async fn api_platform_oauth_start(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(raw_platform): AxumPath<String>,
    Json(req): Json<AccountOAuthStartRequest>,
) -> ApiResult {
    let platform = match require_platform(&raw_platform) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if platform == PLATFORM_ANTIGRAVITY {
        return crate::accounts_api::api_oauth_start(State(coord), Json(req)).await;
    }

    let mode = req
        .mode
        .as_deref()
        .unwrap_or("oauth")
        .trim()
        .to_ascii_lowercase();

    // 分支 A：Codex Device Code 授权（免 1455 端口冲突，强制经由选定独立出口轮询）
    if platform == PLATFORM_CODEX && mode == "device_code" {
        let (landing, relay, iso) = match resolve_route_for_seat(&coord, "chatgpt", req.bound_node_id.as_deref()) {
            Ok(r) => r,
            Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
        };
        let dev = match start_codex_device_auth(&coord.connector, relay.as_ref(), &landing, &iso).await {
            Ok(d) => d,
            Err(e) => return err_json(StatusCode::BAD_GATEWAY, e.to_string()),
        };
        if req.open_browser.unwrap_or(false) {
            let _ = open_url_in_default_browser(&dev.verification_url);
        }
        let session_id = format!("dev_{}", new_short_hex(12));
        let cancel_token = CancellationToken::new();
        let initial_msg = format!(
            "请在浏览器输入设备码 {}（每 {}s 经「{}」自动轮询授权状态）...",
            dev.user_code, dev.interval_seconds, landing.name
        );
        let rec = OAuthSessionRecord {
            session_id: session_id.clone(),
            platform: PLATFORM_CODEX.to_string(),
            state_token: String::new(),
            oauth_client_id: aph_apps::multi_accounts::CODEX_OAUTH_CLIENT_ID.to_string(),
            redirect_uri: CODEX_DEVICE_REDIRECT_URI.to_string(),
            auth_url: dev.verification_url.clone(),
            code_verifier: None,
            user_code: Some(dev.user_code.clone()),
            verification_url: Some(dev.verification_url.clone()),
            device_auth_id: Some(dev.device_auth_id.clone()),
            bound_node_id: req.bound_node_id.clone().filter(|s| !s.trim().is_empty()),
            label: req.label.clone().filter(|s| !s.trim().is_empty()),
            status: "pending".to_string(),
            message: Some(initial_msg.clone()),
            account: None,
            cancel_token: cancel_token.clone(),
            created_at: Instant::now(),
        };
        {
            let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
            for prev in sessions.values_mut() {
                if prev.status == "pending" {
                    prev.status = "cancelled".to_string();
                    prev.cancel_token.cancel();
                }
            }
            sessions.retain(|_, v| v.created_at.elapsed() < Duration::from_secs(900));
            sessions.insert(session_id.clone(), rec);
        }

        // 后台轮询 OpenAI Device Code（15 分钟超时）
        let bg_coord = Arc::clone(&coord);
        let bg_sid = session_id.clone();
        let bg_ct = cancel_token.clone();
        let dev_id = dev.device_auth_id.clone();
        let user_code = dev.user_code.clone();
        let poll_sec = dev.interval_seconds;
        tokio::spawn(async move {
            let deadline = tokio::time::sleep(Duration::from_secs(15 * 60));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    _ = bg_ct.cancelled() => break,
                    _ = bg_coord.shutdown_token.cancelled() => break,
                    _ = &mut deadline => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, "Codex Device Code 授权已超时（15 分钟），请重新获取验证码");
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(poll_sec)) => {}
                }
                match poll_codex_device_auth(
                    &bg_coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &dev_id,
                    &user_code,
                )
                .await
                {
                    CodexDevicePollOutcome::Pending => continue,
                    CodexDevicePollOutcome::Authorized {
                        authorization_code,
                        code_verifier,
                    } => {
                        let _ = complete_platform_oauth_exchange(
                            Arc::clone(&bg_coord),
                            bg_sid.clone(),
                            authorization_code,
                            None,
                            Some(code_verifier),
                            Some(CODEX_DEVICE_REDIRECT_URI.to_string()),
                        )
                        .await;
                        break;
                    }
                    CodexDevicePollOutcome::Error(msg) => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, &msg);
                        break;
                    }
                }
            }
        });

        return ok_json(json!({
            "sessionId": session_id,
            "mode": "device_code",
            "authUrl": dev.verification_url,
            "verificationUrl": dev.verification_url,
            "userCode": dev.user_code,
            "intervalSeconds": dev.interval_seconds,
            "redirectUri": CODEX_DEVICE_REDIRECT_URI,
            "status": "pending",
            "message": initial_msg,
        }));
    }

    // 分支 A2：Cursor Deep-Control PKCE 无端口轮询授权
    if platform == PLATFORM_CURSOR {
        let (landing, relay, iso) = match resolve_route_for_seat(&coord, "cursor", req.bound_node_id.as_deref()) {
            Ok(r) => r,
            Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
        };
        let started = start_cursor_deep_control_login();
        if req.open_browser.unwrap_or(false) {
            let _ = open_url_in_default_browser(&started.authorize_url);
        }
        let session_id = format!("cur_{}", new_short_hex(12));
        let cancel_token = CancellationToken::new();
        let initial_msg = format!(
            "已生成 Cursor Deep-Control PKCE 会话，正在经「{}」每 2 秒安全轮询登录结果...",
            landing.name
        );
        let bound_nid = req.bound_node_id.clone().filter(|s| !s.trim().is_empty());
        let label_opt = req.label.clone().filter(|s| !s.trim().is_empty());
        let rec = OAuthSessionRecord {
            session_id: session_id.clone(),
            platform: PLATFORM_CURSOR.to_string(),
            state_token: started.uuid.clone(),
            oauth_client_id: "cursor-deep-control".to_string(),
            redirect_uri: started.authorize_url.clone(),
            auth_url: started.authorize_url.clone(),
            code_verifier: Some(started.code_verifier.clone()),
            user_code: None,
            verification_url: Some(started.authorize_url.clone()),
            device_auth_id: Some(started.uuid.clone()),
            bound_node_id: bound_nid.clone(),
            label: label_opt.clone(),
            status: "pending".to_string(),
            message: Some(initial_msg.clone()),
            account: None,
            cancel_token: cancel_token.clone(),
            created_at: Instant::now(),
        };
        register_pending_session(&coord, rec);

        let bg_coord = Arc::clone(&coord);
        let bg_sid = session_id.clone();
        let bg_ct = cancel_token.clone();
        let uuid = started.uuid.clone();
        let verifier = started.code_verifier.clone();
        tokio::spawn(async move {
            let deadline = tokio::time::sleep(Duration::from_secs(5 * 60));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    _ = bg_ct.cancelled() => break,
                    _ = bg_coord.shutdown_token.cancelled() => break,
                    _ = &mut deadline => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, "Cursor Deep-Control 授权超时（5 分钟），请重试");
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                match poll_cursor_deep_control_login(
                    &bg_coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &uuid,
                    &verifier,
                    None,
                )
                .await
                {
                    CursorPollOutcome::Pending => continue,
                    CursorPollOutcome::Failed(msg) => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, &msg);
                        break;
                    }
                    CursorPollOutcome::Completed {
                        access_token,
                        refresh_token,
                        auth_id,
                        email,
                        membership_type,
                    } => {
                        let mut meta = BTreeMap::new();
                        if let Some(aid) = auth_id {
                            meta.insert("auth_id".to_string(), aid);
                        }
                        let quota_snap = best_effort_fetch_platform_quota(
                            &bg_coord,
                            PLATFORM_CURSOR,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            Some(&access_token),
                            &meta,
                        )
                        .await;
                        let resolved_email = email.unwrap_or_else(|| {
                            meta.get("auth_id")
                                .map(|id| format!("{id}@cursor.local"))
                                .unwrap_or_else(|| format!("cursor-{}@cursor.local", new_short_hex(6)))
                        });
                        let incoming = ManagedAccount {
                            id: format!("acct_{}", new_short_hex(8)),
                            platform: PLATFORM_CURSOR.to_string(),
                            email: resolved_email,
                            label: label_opt.clone(),
                            source: "oauth".to_string(),
                            auth_mode: "oauth".to_string(),
                            provider_meta: meta,
                            plan_tier: quota_snap
                                .as_ref()
                                .and_then(|q| q.plan_tier.clone())
                                .or(membership_type),
                            quota: quota_snap,
                            refresh_token,
                            access_token: Some(access_token),
                            bound_node_id: bound_nid.clone(),
                            status: "valid".to_string(),
                            last_refreshed_at: Some(Local::now().fixed_offset()),
                            ..ManagedAccount::default()
                        };
                        finalize_polled_account_session(&bg_coord, &bg_sid, PLATFORM_CURSOR, &landing.name, incoming);
                        break;
                    }
                }
            }
        });

        return ok_json(json!({
            "sessionId": session_id,
            "mode": "oauth",
            "authUrl": started.authorize_url,
            "verificationUrl": started.authorize_url,
            "status": "pending",
            "message": initial_msg,
        }));
    }

    // 分支 A3：GitHub Copilot 公开 Device Flow（零硬编码 client_secret）
    if platform == PLATFORM_COPILOT {
        let (landing, relay, iso) =
            match resolve_route_for_seat(&coord, "vscode-copilot", req.bound_node_id.as_deref()) {
                Ok(r) => r,
                Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
            };
        let dev = match start_copilot_device_auth(&coord.connector, relay.as_ref(), &landing, &iso, None).await {
            Ok(d) => d,
            Err(e) => return err_json(StatusCode::BAD_GATEWAY, e.to_string()),
        };
        if req.open_browser.unwrap_or(false) {
            let _ = open_url_in_default_browser(&dev.verification_uri);
        }
        let session_id = format!("cop_{}", new_short_hex(12));
        let cancel_token = CancellationToken::new();
        let initial_msg = format!(
            "请在 GitHub 验证页输入设备码 {}（每 {}s 经「{}」轮询授权状态）...",
            dev.user_code, dev.interval_secs, landing.name
        );
        let bound_nid = req.bound_node_id.clone().filter(|s| !s.trim().is_empty());
        let label_opt = req.label.clone().filter(|s| !s.trim().is_empty());
        let rec = OAuthSessionRecord {
            session_id: session_id.clone(),
            platform: PLATFORM_COPILOT.to_string(),
            state_token: String::new(),
            oauth_client_id: COPILOT_DEVICE_CLIENT_ID.to_string(),
            redirect_uri: dev.verification_uri.clone(),
            auth_url: dev.verification_uri.clone(),
            code_verifier: None,
            user_code: Some(dev.user_code.clone()),
            verification_url: Some(dev.verification_uri.clone()),
            device_auth_id: Some(dev.device_code.clone()),
            bound_node_id: bound_nid.clone(),
            label: label_opt.clone(),
            status: "pending".to_string(),
            message: Some(initial_msg.clone()),
            account: None,
            cancel_token: cancel_token.clone(),
            created_at: Instant::now(),
        };
        register_pending_session(&coord, rec);

        let bg_coord = Arc::clone(&coord);
        let bg_sid = session_id.clone();
        let bg_ct = cancel_token.clone();
        let device_code = dev.device_code.clone();
        let mut poll_secs = dev.interval_secs;
        tokio::spawn(async move {
            let deadline = tokio::time::sleep(Duration::from_secs(dev.expires_in.clamp(120, 900) as u64));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    _ = bg_ct.cancelled() => break,
                    _ = bg_coord.shutdown_token.cancelled() => break,
                    _ = &mut deadline => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, "GitHub Device Flow 授权已超时，请重新获取验证码");
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(poll_secs)) => {}
                }
                match poll_copilot_device_auth(
                    &bg_coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &device_code,
                    None,
                )
                .await
                {
                    CopilotDevicePollOutcome::Pending => continue,
                    CopilotDevicePollOutcome::SlowDown => {
                        poll_secs = (poll_secs + 5).min(30);
                        continue;
                    }
                    CopilotDevicePollOutcome::Expired => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, "GitHub 设备码已过期，请重新生成");
                        break;
                    }
                    CopilotDevicePollOutcome::Denied => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, "用户拒绝了 GitHub Copilot 授权");
                        break;
                    }
                    CopilotDevicePollOutcome::Failed(msg) => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, &msg);
                        break;
                    }
                    CopilotDevicePollOutcome::Completed(gh_tok) => {
                        let info = fetch_copilot_user_and_quota(
                            &bg_coord.connector,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            &gh_tok,
                            None,
                        )
                        .await
                        .ok();
                        let mut meta = BTreeMap::new();
                        if let Some(login) = info.as_ref().and_then(|i| i.login.clone()) {
                            meta.insert("github_login".to_string(), login);
                        }
                        let email = info
                            .as_ref()
                            .and_then(|i| i.email.clone())
                            .or_else(|| meta.get("github_login").map(|l| format!("{l}@github.com")))
                            .unwrap_or_else(|| format!("copilot-{}@github.com", new_short_hex(6)));
                        let quota = info.as_ref().and_then(|i| i.quota.clone());
                        let incoming = ManagedAccount {
                            id: format!("acct_{}", new_short_hex(8)),
                            platform: PLATFORM_COPILOT.to_string(),
                            email,
                            display_name: info.and_then(|i| i.display_name),
                            label: label_opt.clone(),
                            source: "device_code".to_string(),
                            auth_mode: "device_code".to_string(),
                            provider_meta: meta,
                            plan_tier: quota.as_ref().and_then(|q| q.plan_tier.clone()),
                            quota,
                            refresh_token: Some(gh_tok.clone()),
                            access_token: Some(gh_tok),
                            bound_node_id: bound_nid.clone(),
                            status: "valid".to_string(),
                            last_refreshed_at: Some(Local::now().fixed_offset()),
                            ..ManagedAccount::default()
                        };
                        finalize_polled_account_session(&bg_coord, &bg_sid, PLATFORM_COPILOT, &landing.name, incoming);
                        break;
                    }
                }
            }
        });

        return ok_json(json!({
            "sessionId": session_id,
            "mode": "device_code",
            "authUrl": dev.verification_uri,
            "verificationUrl": dev.verification_uri,
            "userCode": dev.user_code,
            "intervalSeconds": dev.interval_secs,
            "status": "pending",
            "message": initial_msg,
        }));
    }

    // 分支 A4：Kiro AWS Builder ID / IAM Identity Center 动态 OIDC Device Flow（零硬编码密钥）
    if platform == PLATFORM_KIRO {
        let (landing, relay, iso) = match resolve_route_for_seat(&coord, "kiro", req.bound_node_id.as_deref()) {
            Ok(r) => r,
            Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
        };
        let region = normalize_kiro_region(req.region.as_deref());
        let start_url = req
            .start_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(KIRO_BUILDER_ID_START_URL)
            .to_string();

        let reg = match register_kiro_oidc_client(
            &coord.connector,
            relay.as_ref(),
            &landing,
            &iso,
            &region,
            None,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return err_json(StatusCode::BAD_GATEWAY, e.to_string()),
        };
        let dev = match start_kiro_oidc_device_auth(
            &coord.connector,
            relay.as_ref(),
            &landing,
            &iso,
            &region,
            &reg.client_id,
            &reg.client_secret,
            Some(&start_url),
            None,
        )
        .await
        {
            Ok(d) => d,
            Err(e) => return err_json(StatusCode::BAD_GATEWAY, e.to_string()),
        };
        if req.open_browser.unwrap_or(false) {
            let _ = open_url_in_default_browser(&dev.verification_uri_complete);
        }
        let session_id = format!("kiro_{}", new_short_hex(12));
        let cancel_token = CancellationToken::new();
        let initial_msg = format!(
            "请在 AWS 验证页确认设备码 {}（区域 {region} · 经「{}」轮询中）...",
            dev.user_code, landing.name
        );
        let bound_nid = req.bound_node_id.clone().filter(|s| !s.trim().is_empty());
        let label_opt = req.label.clone().filter(|s| !s.trim().is_empty());
        let rec = OAuthSessionRecord {
            session_id: session_id.clone(),
            platform: PLATFORM_KIRO.to_string(),
            state_token: String::new(),
            oauth_client_id: reg.client_id.clone(),
            redirect_uri: dev.verification_uri_complete.clone(),
            auth_url: dev.verification_uri_complete.clone(),
            code_verifier: None,
            user_code: Some(dev.user_code.clone()),
            verification_url: Some(dev.verification_uri_complete.clone()),
            device_auth_id: Some(dev.device_code.clone()),
            bound_node_id: bound_nid.clone(),
            label: label_opt.clone(),
            status: "pending".to_string(),
            message: Some(initial_msg.clone()),
            account: None,
            cancel_token: cancel_token.clone(),
            created_at: Instant::now(),
        };
        register_pending_session(&coord, rec);

        let bg_coord = Arc::clone(&coord);
        let bg_sid = session_id.clone();
        let bg_ct = cancel_token.clone();
        let device_code = dev.device_code.clone();
        let cid = reg.client_id.clone();
        let csec = reg.client_secret.clone();
        let mut poll_secs = dev.interval_secs;
        tokio::spawn(async move {
            let deadline = tokio::time::sleep(Duration::from_secs(dev.expires_in.clamp(120, 600) as u64));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    _ = bg_ct.cancelled() => break,
                    _ = bg_coord.shutdown_token.cancelled() => break,
                    _ = &mut deadline => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, "Kiro AWS OIDC 授权超时，请重新发起");
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(poll_secs)) => {}
                }
                match poll_kiro_oidc_device_token(
                    &bg_coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &region,
                    &cid,
                    &csec,
                    &device_code,
                    None,
                )
                .await
                {
                    KiroDevicePollOutcome::Pending => continue,
                    KiroDevicePollOutcome::SlowDown => {
                        poll_secs = (poll_secs + 3).min(20);
                        continue;
                    }
                    KiroDevicePollOutcome::Expired => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, "Kiro AWS 设备码已过期");
                        break;
                    }
                    KiroDevicePollOutcome::Failed(msg) => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, &msg);
                        break;
                    }
                    KiroDevicePollOutcome::Completed {
                        access_token,
                        refresh_token,
                        expires_in,
                    } => {
                        let kiro_q = fetch_kiro_plan_and_quota(
                            &bg_coord.connector,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            &access_token,
                            Some(&region),
                            None,
                            None,
                        )
                        .await
                        .ok();
                        let mut meta = BTreeMap::new();
                        meta.insert("idc_region".to_string(), region.clone());
                        meta.insert("start_url".to_string(), start_url.clone());
                        meta.insert("auth_method".to_string(), "IdC".to_string());
                        meta.insert(
                            "kiro_provider".to_string(),
                            if start_url == KIRO_BUILDER_ID_START_URL {
                                "BuilderId".to_string()
                            } else {
                                "Enterprise".to_string()
                            },
                        );
                        meta.insert("client_id_hash".to_string(), sha1_hex_lower(&start_url));
                        let email = kiro_q
                            .as_ref()
                            .and_then(|q| q.email.clone())
                            .unwrap_or_else(|| format!("kiro-{}@aws.local", new_short_hex(6)));
                        let is_banned = kiro_q.as_ref().is_some_and(|q| q.banned);
                        let ban_reason = kiro_q.as_ref().and_then(|q| q.ban_reason.clone());
                        let mut incoming = ManagedAccount {
                            id: format!("acct_{}", new_short_hex(8)),
                            platform: PLATFORM_KIRO.to_string(),
                            email,
                            label: label_opt.clone(),
                            source: "device_code".to_string(),
                            auth_mode: "device_code".to_string(),
                            provider_meta: meta,
                            plan_tier: kiro_q.as_ref().and_then(|q| q.plan_tier.clone()),
                            quota: kiro_q.and_then(|q| q.quota),
                            refresh_token,
                            access_token: Some(access_token),
                            expiry_timestamp: Utc::now().timestamp() + expires_in,
                            bound_node_id: bound_nid.clone(),
                            status: if is_banned { "banned".to_string() } else { "valid".to_string() },
                            last_error: ban_reason,
                            last_refreshed_at: Some(Local::now().fixed_offset()),
                            ..ManagedAccount::default()
                        };
                        incoming.set_extra_secret_field("kiro_client_id", Some(cid.clone()));
                        incoming.set_extra_secret_field("kiro_client_secret", Some(csec.clone()));
                        finalize_polled_account_session(&bg_coord, &bg_sid, PLATFORM_KIRO, &landing.name, incoming);
                        break;
                    }
                }
            }
        });

        return ok_json(json!({
            "sessionId": session_id,
            "mode": "device_code",
            "authUrl": dev.verification_uri_complete,
            "verificationUrl": dev.verification_uri_complete,
            "userCode": dev.user_code,
            "intervalSeconds": dev.interval_secs,
            "status": "pending",
            "message": initial_msg,
        }));
    }

    // 分支 A4：CodeBuddy 零端口 auth/state 轮询登录（支持国际版 codebuddy.ai 与国内版 codebuddy.cn）
    if platform == PLATFORM_CODEBUDDY {
        let (landing, relay, iso) = match resolve_route_for_seat(&coord, "codebuddy", req.bound_node_id.as_deref()) {
            Ok(r) => r,
            Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
        };
        let region = normalize_codebuddy_region(req.region.as_deref());
        let sess = match start_codebuddy_state_login(&coord.connector, relay.as_ref(), &landing, &iso, &region).await {
            Ok(s) => s,
            Err(e) => return err_json(StatusCode::BAD_GATEWAY, e.to_string()),
        };
        if req.open_browser.unwrap_or(false) {
            let _ = open_url_in_default_browser(&sess.verification_uri);
        }
        let session_id = format!("cb_{}", new_short_hex(12));
        let cancel_token = CancellationToken::new();
        let region_label = if region == "cn" { "国内版 codebuddy.cn" } else { "国际版 codebuddy.ai" };
        let initial_msg = format!(
            "请在浏览器完成 CodeBuddy（{region_label}）授权登录，后台正经「{}」自动轮询登录态（无需本地端口）...",
            landing.name
        );
        let bound_nid = req.bound_node_id.clone().filter(|s| !s.trim().is_empty());
        let label_opt = req.label.clone().filter(|s| !s.trim().is_empty());
        let rec = OAuthSessionRecord {
            session_id: session_id.clone(),
            platform: PLATFORM_CODEBUDDY.to_string(),
            state_token: sess.state.clone(),
            oauth_client_id: "codebuddy-ide".to_string(),
            redirect_uri: sess.verification_uri.clone(),
            auth_url: sess.verification_uri.clone(),
            code_verifier: None,
            user_code: None,
            verification_url: Some(sess.verification_uri.clone()),
            device_auth_id: Some(region.clone()),
            bound_node_id: bound_nid.clone(),
            label: label_opt.clone(),
            status: "pending".to_string(),
            message: Some(initial_msg.clone()),
            account: None,
            cancel_token: cancel_token.clone(),
            created_at: Instant::now(),
        };
        register_pending_session(&coord, rec);

        let bg_coord = Arc::clone(&coord);
        let bg_sid = session_id.clone();
        let bg_ct = cancel_token.clone();
        let bg_state = sess.state.clone();
        let bg_region = region.clone();
        tokio::spawn(async move {
            let deadline = tokio::time::sleep(Duration::from_secs(10 * 60));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    _ = bg_ct.cancelled() => break,
                    _ = bg_coord.shutdown_token.cancelled() => break,
                    _ = &mut deadline => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, "CodeBuddy 登录轮询已超时（10 分钟），请重新发起");
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                match poll_codebuddy_state_token(
                    &bg_coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &bg_region,
                    &bg_state,
                )
                .await
                {
                    Ok(CodeBuddyPollOutcome::Pending) => continue,
                    Ok(CodeBuddyPollOutcome::Expired(msg)) => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, &msg);
                        break;
                    }
                    Err(e) => {
                        mark_multi_oauth_error(&bg_coord, &bg_sid, &e.to_string());
                        break;
                    }
                    Ok(CodeBuddyPollOutcome::Completed(tok)) => {
                        let mut meta = BTreeMap::new();
                        meta.insert("region_edition".to_string(), bg_region.clone());
                        if let Some(ref d) = tok.domain {
                            meta.insert("domain".to_string(), d.clone());
                        }
                        let detail = fetch_codebuddy_user_and_quota(
                            &bg_coord.connector,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            &bg_region,
                            &tok.access_token,
                            tok.domain.as_deref(),
                        )
                        .await
                        .ok();
                        let email = detail
                            .as_ref()
                            .and_then(|(e, _, _, _)| e.clone())
                            .unwrap_or_else(|| format!("codebuddy-{}-{}@codebuddy.local", bg_region, new_short_hex(6)));
                        let display_name = detail.as_ref().and_then(|(_, n, _, _)| n.clone());
                        if let Some(ent) = detail.as_ref().and_then(|(_, _, ent, _)| ent.clone()) {
                            meta.insert("enterprise_name".to_string(), ent);
                        }
                        let quota = detail.map(|(_, _, _, q)| q);
                        let plan_tier = quota.as_ref().and_then(|q| q.plan_tier.clone());
                        let incoming = ManagedAccount {
                            id: format!("acct_{}", new_short_hex(8)),
                            platform: PLATFORM_CODEBUDDY.to_string(),
                            email,
                            display_name,
                            label: label_opt.clone(),
                            source: "oauth".to_string(),
                            auth_mode: "oauth".to_string(),
                            provider_meta: meta,
                            plan_tier,
                            quota,
                            refresh_token: tok.refresh_token,
                            access_token: Some(tok.access_token),
                            expiry_timestamp: tok.expiry_timestamp,
                            bound_node_id: bound_nid.clone(),
                            status: "valid".to_string(),
                            last_refreshed_at: Some(Local::now().fixed_offset()),
                            ..ManagedAccount::default()
                        };
                        finalize_polled_account_session(&bg_coord, &bg_sid, PLATFORM_CODEBUDDY, &landing.name, incoming);
                        break;
                    }
                }
            }
        });

        return ok_json(json!({
            "sessionId": session_id,
            "mode": "poll",
            "authUrl": sess.verification_uri,
            "verificationUrl": sess.verification_uri,
            "status": "pending",
            "message": initial_msg,
        }));
    }

    // 分支 B：标准 OAuth PKCE / Windsurf / Zed RSA-OAEP / Trae 双栈本地环回监听
    // 绑定固定端口（如 Codex :1455）前，先主动取消之前挂起的会话以释放旧监听端口
    {
        let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
        for prev in sessions.values_mut() {
            if prev.status == "pending" {
                prev.status = "cancelled".to_string();
                prev.message = Some("已被新的 OAuth 授权会话替代".to_string());
                prev.cancel_token.cancel();
            }
        }
    }
    let (fixed_port, cb_path) = match platform {
        PLATFORM_CODEX => (Some(CODEX_OAUTH_CALLBACK_PORT), "/auth/callback"),
        PLATFORM_CLAUDE => (None, "/callback"),
        PLATFORM_WINDSURF => (None, "/windsurf-auth-callback"),
        PLATFORM_ZED => (None, "/"),
        PLATFORM_TRAE => (None, "/authorize"),
        _ => (None, "/oauth-callback"),
    };
    let (v4, v6, listen_port, redirect_uri) = {
        let mut last_err = String::new();
        let mut bound = None;
        for attempt in 0..4 {
            match bind_loopback_for_platform(fixed_port, cb_path).await {
                Ok(b) => {
                    bound = Some(b);
                    break;
                }
                Err(e) => {
                    last_err = e;
                    if fixed_port.is_some() && attempt < 3 {
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        continue;
                    }
                    break;
                }
            }
        }
        match bound {
            Some(b) => b,
            None => return err_json(StatusCode::CONFLICT, last_err),
        }
    };

    let session_id = format!("oauth_{}", new_short_hex(12));
    let mut state_token = format!("{}{}", new_short_hex(32), new_short_hex(32));
    let (mut verifier, challenge) = generate_pkce_pair();
    let mut user_code_opt: Option<String> = None;
    let mut device_auth_opt: Option<String> = None;
    let (auth_url, client_id) = match platform {
        PLATFORM_CODEX => match build_codex_oauth_authorize_url(&redirect_uri, &state_token, &challenge) {
            Ok(u) => (u, aph_apps::multi_accounts::CODEX_OAUTH_CLIENT_ID.to_string()),
            Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e),
        },
        PLATFORM_CLAUDE => match build_claude_oauth_authorize_url(&redirect_uri, &state_token, &challenge) {
            Ok(u) => (u, aph_apps::multi_accounts::CLAUDE_OAUTH_CLIENT_ID.to_string()),
            Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e),
        },
        PLATFORM_GEMINI_CLI => {
            let cands = match resolve_gemini_cli_oauth_candidates(&coord, None) {
                Ok(c) => c,
                Err(e) => return err_json(StatusCode::PRECONDITION_REQUIRED, e.to_string()),
            };
            let cid = cands[0].client_id.clone();
            match build_gemini_cli_oauth_authorize_url(&cid, &redirect_uri, &state_token) {
                Ok(u) => (u, cid),
                Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e),
            }
        }
        PLATFORM_WINDSURF => (
            build_windsurf_oauth_authorize_url(&redirect_uri, &state_token),
            aph_apps::phase3_accounts::WINDSURF_PUBLIC_CLIENT_ID.to_string(),
        ),
        PLATFORM_ZED => {
            let kp = match generate_zed_rsa_keypair() {
                Ok(k) => k,
                Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e),
            };
            let u = build_zed_native_signin_url(listen_port, &kp.public_key_der_b64);
            // Zed 使用临时 RSA-2048 私钥解密回调，不校对 CSRF state
            state_token.clear();
            verifier = kp.private_key_der_b64;
            user_code_opt = Some(kp.fingerprint);
            (u, "zed-native-rsa".to_string())
        }
        PLATFORM_TRAE => {
            let reg = normalize_trae_region(req.region.as_deref());
            device_auth_opt = Some(reg.clone());
            let (landing, relay, iso) = match resolve_route_for_seat(&coord, "trae", req.bound_node_id.as_deref()) {
                Ok(r) => r,
                Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
            };
            let u = start_trae_oauth_over_node(
                &coord.connector,
                relay.as_ref(),
                &landing,
                &iso,
                &reg,
                &redirect_uri,
                &state_token,
                &challenge,
            )
            .await;
            (u, aph_apps::phase3_accounts::TRAE_PUBLIC_CLIENT_ID.to_string())
        }
        _ => return err_json(StatusCode::BAD_REQUEST, "该平台暂不支持 OAuth 授权"),
    };

    let browser_err = if req.open_browser.unwrap_or(false) {
        open_url_in_default_browser(&auth_url).err()
    } else {
        None
    };
    let initial_msg = if let Some(ref e) = browser_err {
        format!("自动唤起浏览器失败（{e}），请点击「复制授权链接」手动打开。")
    } else if req.open_browser.unwrap_or(false) {
        format!("已唤起默认浏览器，等待 {} 授权回调（10 分钟内有效）...", platform_display_name(platform))
    } else {
        "本地一次性环回监听已就绪（10 分钟内有效），请打开或复制授权链接。".to_string()
    };

    let cancel_token = CancellationToken::new();
    let rec = OAuthSessionRecord {
        session_id: session_id.clone(),
        platform: platform.to_string(),
        state_token: state_token.clone(),
        oauth_client_id: client_id,
        redirect_uri: redirect_uri.clone(),
        auth_url: auth_url.clone(),
        code_verifier: Some(verifier),
        user_code: user_code_opt.clone(),
        verification_url: None,
        device_auth_id: device_auth_opt,
        bound_node_id: req.bound_node_id.clone().filter(|s| !s.trim().is_empty()),
        label: req.label.clone().filter(|s| !s.trim().is_empty()),
        status: "pending".to_string(),
        message: Some(initial_msg.clone()),
        account: None,
        cancel_token: cancel_token.clone(),
        created_at: Instant::now(),
    };
    {
        let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
        for prev in sessions.values_mut() {
            if prev.status == "pending" {
                prev.status = "cancelled".to_string();
                prev.cancel_token.cancel();
            }
        }
        sessions.retain(|_, v| v.created_at.elapsed() < Duration::from_secs(900));
        sessions.insert(session_id.clone(), rec);
    }

    // 启动后台环回监听（立即响应浏览器成功页 + 异步换码）
    let bg_coord = Arc::clone(&coord);
    let bg_sid = session_id.clone();
    let bg_state = state_token.clone();
    let bg_ct = cancel_token.clone();
    let bg_platform = platform.to_string();
    let expected_path = cb_path.to_string();
    tokio::spawn(async move {
        let timeout = tokio::time::sleep(Duration::from_secs(10 * 60));
        tokio::pin!(timeout);
        loop {
            let accept_res = tokio::select! {
                _ = bg_ct.cancelled() => break,
                _ = bg_coord.shutdown_token.cancelled() => break,
                _ = &mut timeout => {
                    mark_multi_oauth_error(&bg_coord, &bg_sid, "OAuth 授权监听已超时（10 分钟），请重新发起");
                    break;
                }
                res = async {
                    match v4.as_ref() {
                        Some(l) => l.accept().await,
                        None => std::future::pending().await,
                    }
                } => res,
                res = async {
                    match v6.as_ref() {
                        Some(l) => l.accept().await,
                        None => std::future::pending().await,
                    }
                } => res,
            };
            let mut stream = match accept_res {
                Ok((s, _)) => s,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let pref_lang = bg_coord
                .doc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .preferences
                .language
                .clone();
            let handled = tokio::select! {
                _ = bg_ct.cancelled() => break,
                _ = bg_coord.shutdown_token.cancelled() => break,
                out = read_and_respond_callback(&mut stream, &bg_platform, listen_port, &expected_path, &bg_state, &pref_lang) => out,
            };
            if let Some(outcome) = handled {
                // 收到有效回调后立即释放本地环回监听端口，避免换码期间占用固定端口
                drop(v4);
                drop(v6);
                match outcome {
                    Ok((code, st)) => {
                        let _ = complete_platform_oauth_exchange(
                            Arc::clone(&bg_coord),
                            bg_sid.clone(),
                            code,
                            st,
                            None,
                            None,
                        )
                        .await;
                    }
                    Err(e) => mark_multi_oauth_error(&bg_coord, &bg_sid, &e),
                }
                break;
            }
        }
    });

    ok_json(json!({
        "sessionId": session_id,
        "mode": "oauth",
        "authUrl": auth_url,
        "redirectUri": redirect_uri,
        "userCode": user_code_opt,
        "status": "pending",
        "message": initial_msg,
    }))
}

async fn read_and_respond_callback(
    stream: &mut tokio::net::TcpStream,
    platform: &str,
    port: u16,
    expected_path: &str,
    expected_state: &str,
    pref_lang: &str,
) -> Option<Result<(String, Option<String>), String>> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    loop {
        let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await else {
            return None;
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 32 * 1024 {
            break;
        }
    }
    if buf.is_empty() {
        return None;
    }
    let raw = String::from_utf8_lossy(&buf);
    let accept_lang = crate::accounts_api::extract_raw_http_accept_language(&raw);
    let locale = aph_core::resolve_ui_locale(pref_lang, accept_lang);
    let req_line = raw.lines().next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method.eq_ignore_ascii_case("OPTIONS") {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        let _ = stream.flush().await;
        return None;
    }
    let full = if target.starts_with("http://") || target.starts_with("https://") {
        target.to_string()
    } else {
        format!("http://localhost:{port}{target}")
    };
    let path = url::Url::parse(&full).map(|u| u.path().to_string()).unwrap_or_default();
    if path != expected_path {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nNot Found").await;
        let _ = stream.flush().await;
        return None;
    }
    let parsed_res: Result<(String, Option<String>), String> = match platform {
        PLATFORM_WINDSURF => parse_windsurf_oauth_callback(&full, Some(expected_state)),
        PLATFORM_ZED => parse_zed_oauth_callback(&full).map(|(uid, enc_tok)| (enc_tok, Some(uid))),
        _ => parse_manual_oauth_callback(&full),
    };
    match parsed_res {
        Ok((code, state)) => {
            if !expected_state.is_empty() && state.as_deref() != Some(expected_state) {
                let (title, detail) = crate::accounts_api::oauth_localized_copy(locale, "csrf_err");
                let resp = crate::accounts_api::oauth_html_page(locale, false, title, detail, false);
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.flush().await;
                return Some(Err("CSRF state 校验失败".to_string()));
            }
            let (title, detail) = crate::accounts_api::oauth_localized_copy(locale, "ok_generic");
            let resp = crate::accounts_api::oauth_html_page(locale, true, title, detail, true);
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            Some(Ok((code, state)))
        }
        Err(e) => {
            let (title, _) = crate::accounts_api::oauth_localized_copy(locale, "incomplete");
            let resp = crate::accounts_api::oauth_html_page(locale, false, title, &e, false);
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            Some(Err(e))
        }
    }
}

pub async fn api_platform_oauth_status(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(_raw_platform): AxumPath<String>,
    Query(q): Query<OAuthStatusQuery>,
) -> ApiResult {
    let sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = sessions.get(&q.session_id) else {
        return err_json(StatusCode::NOT_FOUND, "未找到该 OAuth 会话");
    };
    ok_json(json!({
        "sessionId": rec.session_id,
        "platform": rec.platform,
        "status": rec.status,
        "message": rec.message,
        "redirectUri": rec.redirect_uri,
        "userCode": rec.user_code,
        "verificationUrl": rec.verification_url,
        "account": rec.account,
    }))
}

pub async fn api_platform_oauth_manual_callback(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(raw_platform): AxumPath<String>,
    Json(req): Json<AccountOAuthManualCallbackRequest>,
) -> ApiResult {
    let platform = match require_platform(&raw_platform) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if platform == PLATFORM_ANTIGRAVITY {
        return crate::accounts_api::api_oauth_manual_callback(State(coord), Json(req)).await;
    }
    let parsed = match platform {
        PLATFORM_WINDSURF => parse_windsurf_oauth_callback(&req.callback_input, None),
        PLATFORM_ZED => parse_zed_oauth_callback(&req.callback_input).map(|(uid, enc)| (enc, Some(uid))),
        _ => parse_manual_oauth_callback(&req.callback_input),
    };
    let (code, state) = match parsed {
        Ok(v) => v,
        Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
    };
    match complete_platform_oauth_exchange(coord, req.session_id, code, state, None, None).await {
        Ok(acct) => ok_json(json!({ "ok": true, "account": acct })),
        Err(e) => err_json(StatusCode::BAD_REQUEST, e),
    }
}

pub async fn api_platform_oauth_cancel(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(_raw_platform): AxumPath<String>,
    Json(req): Json<AccountOAuthCancelRequest>,
) -> ApiResult {
    crate::accounts_api::api_oauth_cancel(State(coord), Json(req)).await
}

fn register_pending_session(coord: &HubCoordinator, rec: OAuthSessionRecord) {
    let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
    for prev in sessions.values_mut() {
        if prev.status == "pending" {
            prev.status = "cancelled".to_string();
            prev.cancel_token.cancel();
        }
    }
    sessions.retain(|_, v| v.created_at.elapsed() < Duration::from_secs(900));
    sessions.insert(rec.session_id.clone(), rec);
}

fn finalize_polled_account_session(
    coord: &HubCoordinator,
    session_id: &str,
    platform: &str,
    landing_name: &str,
    incoming: ManagedAccount,
) {
    // 落盘前校验会话仍处于 pending 状态且未被取消，防止已取消/被替换的轮询任务仍偷偷入库
    let still_pending = {
        let sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions
            .get(session_id)
            .is_some_and(|rec| rec.status == "pending" && !rec.cancel_token.is_cancelled())
    };
    if !still_pending {
        return;
    }

    let dto = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let saved = upsert_account_locked(&mut d.accounts, incoming);
        let _ = coord.store.save(&d);
        let pool = coord.build_platform_pool_summary(&d, platform);
        pool.accounts
            .into_iter()
            .find(|a| a.id == saved.id)
            .unwrap_or_else(|| saved.to_public_dto(None, None))
    };
    {
        let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = sessions.get_mut(session_id) {
            rec.status = "completed".to_string();
            rec.message = Some(format!(
                "授权成功：已通过「{landing_name}」加密入库 {}",
                dto.email
            ));
            rec.account = Some(dto.clone());
            rec.cancel_token.cancel();
        }
    }
    coord.bump_revision();
    HubEventLogger::default_logger().info(
        "ACCOUNT",
        format!(
            "{} 授权入库成功：{}（出口={landing_name}）",
            platform_display_name(platform),
            dto.email
        ),
    );
}

// ==================== 9. 后台定时静默刷新（全平台覆盖 + 分平台 429 指数退避 + 休眠号 7 天保活 + 轮换 RT 回写） ====================

pub async fn refresh_due_multi_platform_accounts_background(coord: &Arc<HubCoordinator>) -> bool {
    let due_list = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let mins = d.preferences.account_quota_refresh_minutes;
        if d.accounts.is_empty() {
            return false;
        }
        let all = d.preferences.account_quota_refresh_all;
        let inactive_mins = d.preferences.inactive_account_quota_refresh_minutes;
        let now_ts = Utc::now().timestamp();
        let keepalive_attempts = dormant_keepalive_attempt_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        // (is_active, is_keepalive, platform, account)
        let mut list: Vec<(bool, bool, String, ManagedAccount)> = Vec::new();
        for p in [
            PLATFORM_CODEX,
            PLATFORM_CLAUDE,
            PLATFORM_GEMINI_CLI,
            PLATFORM_CURSOR,
            PLATFORM_COPILOT,
            PLATFORM_KIRO,
            PLATFORM_WINDSURF,
            PLATFORM_ZED,
            PLATFORM_TRAE,
            PLATFORM_CODEBUDDY,
        ] {
            // 分平台 429 冷却保护：某平台冷却期间仅跳过该平台，不影响其他平台正常巡检
            if platform_rate_limit_cooldown_secs(p) > 0 {
                continue;
            }
            let local = coord.read_cached_platform_local_cred(p);
            let active_email = local.as_ref().map(|c| c.email.as_str());
            let active_rt = local.as_ref().and_then(|c| c.refresh_token.as_deref());
            let active_id = crate::accounts_api::select_unique_active_account_id(
                d.accounts
                    .iter()
                    .filter(|a| normalize_platform_id(&a.platform) == Some(p)),
                active_email,
                active_rt,
                None,
            );
            for a in &d.accounts {
                if normalize_platform_id(&a.platform) != Some(p) {
                    continue;
                }
                if a.status.eq_ignore_ascii_case("revoked")
                    || a.status.eq_ignore_ascii_case("banned")
                    || a.auth_mode.eq_ignore_ascii_case("api_key")
                {
                    continue;
                }
                let is_active = active_id.as_deref() == Some(a.id.as_str());

                // 休眠号 7 天低频保活心跳：带 Refresh Token 的闲置号超过 7 天未刷新时主动保活一次防闲置过期
                let has_rt = a.refresh_token.as_deref().is_some_and(|s| !s.trim().is_empty());
                let last_ref_ts = a
                    .last_refreshed_at
                    .map(|dt| dt.timestamp())
                    .unwrap_or_else(|| a.created_at.timestamp());
                let keepalive_due = !is_active
                    && has_rt
                    && matches!(
                        p,
                        PLATFORM_CODEX | PLATFORM_CLAUDE | PLATFORM_GEMINI_CLI | PLATFORM_KIRO | PLATFORM_CODEBUDDY
                    )
                    && now_ts - last_ref_ts >= DORMANT_KEEPALIVE_SECS
                    && now_ts - keepalive_attempts.get(&a.id).copied().unwrap_or(0)
                        >= DORMANT_KEEPALIVE_COOLDOWN_SECS;
                if keepalive_due {
                    list.push((false, true, p.to_string(), a.clone()));
                    continue;
                }

                let Some(target_wait) = crate::accounts_api::resolve_account_refresh_wait_secs(
                    is_active,
                    mins,
                    all,
                    inactive_mins,
                ) else {
                    continue;
                };
                let last_sync = a
                    .quota
                    .as_ref()
                    .and_then(|q| q.fetched_at)
                    .or_else(|| if is_active { None } else { a.last_refreshed_at })
                    .map(|dt| dt.timestamp())
                    .unwrap_or(0);
                if now_ts - last_sync < target_wait {
                    continue;
                }
                if !is_active {
                    let retry_cooldown = target_wait.min(DORMANT_KEEPALIVE_COOLDOWN_SECS);
                    let last_attempt = keepalive_attempts.get(&a.id).copied().unwrap_or(0);
                    if now_ts - last_attempt < retry_cooldown {
                        continue;
                    }
                }
                list.push((is_active, false, p.to_string(), a.clone()));
            }
        }
        list.sort_by_key(|item| (!item.0, item.1));
        list
    };

    if due_list.is_empty() {
        return false;
    }

    let mut changed = false;
    for (idx, (is_active, is_keepalive, platform, acct)) in due_list.into_iter().enumerate() {
        if coord.shutdown_token.is_cancelled() {
            break;
        }
        if platform_rate_limit_cooldown_secs(&platform) > 0 {
            continue;
        }
        if idx > 0 {
            tokio::time::sleep(Duration::from_millis(800)).await;
        }
        let _acct_guard = coord.account_refresh_lock(&acct.id).lock_owned().await;
        if is_keepalive || !is_active {
            if let Ok(mut map) = dormant_keepalive_attempt_map().lock() {
                map.insert(acct.id.clone(), Utc::now().timestamp());
            }
        }
        if refresh_single_multi_platform_account_locked(coord, &platform, acct, is_keepalive).await {
            changed = true;
        }
    }
    changed
}

/// 流量感知智能准实时触发：定向轻刷指定多应用平台的当前唯一激活账号配额
/// - 严格服从平台级 429 指数退避冷却、最小防抖冷却与单账号非阻塞锁（`try_lock_owned`）
pub async fn refresh_active_platform_account_smart(
    coord: &Arc<HubCoordinator>,
    platform: &str,
    min_cooldown_secs: i64,
) -> bool {
    if coord.shutdown_token.is_cancelled() {
        return false;
    }
    let Some(norm_platform) = normalize_platform_id(platform) else {
        return false;
    };
    if norm_platform == PLATFORM_ANTIGRAVITY {
        return crate::accounts_api::refresh_active_agy_account_smart(coord, min_cooldown_secs)
            .await;
    }
    if platform_rate_limit_cooldown_secs(norm_platform) > 0 {
        return false;
    }

    let min_wait = min_cooldown_secs.max(15);
    let candidate = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if d.accounts.is_empty() {
            return false;
        }
        let local = coord.read_cached_platform_local_cred(norm_platform);
        let active_email = local.as_ref().map(|c| c.email.as_str());
        let active_rt = local.as_ref().and_then(|c| c.refresh_token.as_deref());
        let active_id = crate::accounts_api::select_unique_active_account_id(
            d.accounts
                .iter()
                .filter(|a| normalize_platform_id(&a.platform) == Some(norm_platform)),
            active_email,
            active_rt,
            None,
        );
        let Some(aid) = active_id else {
            return false;
        };
        let now_ts = Utc::now().timestamp();
        d.accounts.iter().find(|a| a.id == aid).and_then(|a| {
            if a.status.eq_ignore_ascii_case("revoked")
                || a.status.eq_ignore_ascii_case("banned")
                || a.auth_mode.eq_ignore_ascii_case("api_key")
            {
                return None;
            }
            let last_sync = a
                .quota
                .as_ref()
                .and_then(|q| q.fetched_at)
                .map(|dt| dt.timestamp())
                .unwrap_or(0);
            if now_ts - last_sync < min_wait {
                return None;
            }
            Some(a.clone())
        })
    };

    let Some(acct) = candidate else {
        return false;
    };

    let Ok(_acct_guard) = coord.account_refresh_lock(&acct.id).try_lock_owned() else {
        return false;
    };

    // 加锁后二次确认最新同步时间与 429 冷却状态，防重复触发
    if platform_rate_limit_cooldown_secs(norm_platform) > 0 {
        return false;
    }
    let latest_acct = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let now_ts = Utc::now().timestamp();
        d.accounts.iter().find(|a| a.id == acct.id).and_then(|a| {
            if a.status.eq_ignore_ascii_case("revoked")
                || a.status.eq_ignore_ascii_case("banned")
                || a.auth_mode.eq_ignore_ascii_case("api_key")
            {
                return None;
            }
            let last_sync = a
                .quota
                .as_ref()
                .and_then(|q| q.fetched_at)
                .map(|dt| dt.timestamp())
                .unwrap_or(0);
            if now_ts - last_sync < min_wait {
                return None;
            }
            Some(a.clone())
        })
    };

    let Some(latest_acct) = latest_acct else {
        return false;
    };
    refresh_single_multi_platform_account_locked(coord, norm_platform, latest_acct, false).await
}

async fn refresh_single_multi_platform_account_locked(
    coord: &Arc<HubCoordinator>,
    platform: &str,
    mut acct: ManagedAccount,
    is_keepalive: bool,
) -> bool {
    // 加锁后重新读取最新快照，再做磁盘比新吸收
    if let Some(latest) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.accounts.iter().find(|a| a.id == acct.id).cloned()
    } {
        acct = latest;
    }
    let _ = try_absorb_fresher_local_cred(coord, platform, &mut acct);
    let orig_rt = acct.refresh_token.clone();
    let orig_at = acct.access_token.clone();

    let seat_id = platform_primary_seat_id(platform);
    let Ok((landing, relay, iso)) = resolve_route_for_seat(coord, seat_id, acct.bound_node_id.as_deref()) else {
        return false;
    };
    let now_ts = Utc::now().timestamp();
    let mut active_tok = if is_keepalive {
        None
    } else {
        acct.access_token
            .clone()
            .filter(|s| !s.trim().is_empty() && (acct.expiry_timestamp == 0 || acct.expiry_timestamp > now_ts + LAZY_REFRESH_MARGIN_SECS))
    };
    let mut refreshed_bundle: Option<(String, Option<String>, Option<String>, i64)> = None;

    let mut detail_res = if active_tok.is_some() {
        fetch_platform_quota_detailed(
            coord,
            platform,
            relay.as_ref(),
            &landing,
            &iso,
            active_tok.as_deref(),
            &acct.provider_meta,
        )
        .await
    } else {
        Ok(QuotaFetchDetail {
            quota: None,
            email: None,
            display_name: None,
            github_login: None,
            banned: false,
            ban_reason: None,
        })
    };

    if matches!(detail_res, Err(OAuthError::RateLimited(_))) {
        return false;
    }

    let needs_token_retry = is_keepalive
        || match &detail_res {
            Ok(d) => d.quota.is_none() && !d.banned,
            Err(OAuthError::Revoked(_)) => true,
            Err(_) => false,
        };

    let mut bg_refresh_err: Option<OAuthError> = None;
    if needs_token_retry {
        if let Some(ref rt) = acct.refresh_token.as_deref().filter(|s| !s.trim().is_empty()) {
            match platform {
                PLATFORM_CODEX => {
                    match refresh_codex_access_token(&coord.connector, relay.as_ref(), &landing, &iso, rt, None).await {
                        Ok(tok) => {
                            let new_exp = Utc::now().timestamp() + tok.expires_in;
                            active_tok = Some(tok.access_token.clone());
                            refreshed_bundle = Some((tok.access_token, tok.refresh_token, tok.id_token, new_exp));
                        }
                        Err(e) => bg_refresh_err = Some(e),
                    }
                }
                PLATFORM_CLAUDE => {
                    match refresh_claude_access_token(&coord.connector, relay.as_ref(), &landing, &iso, rt, None).await {
                        Ok((tok, _, _)) => {
                            let new_exp = Utc::now().timestamp() + tok.expires_in;
                            active_tok = Some(tok.access_token.clone());
                            refreshed_bundle = Some((tok.access_token, tok.refresh_token, None, new_exp));
                        }
                        Err(e) => bg_refresh_err = Some(e),
                    }
                }
                PLATFORM_GEMINI_CLI => {
                    let pref_aud = acct.id_token.as_deref().and_then(decode_jwt_aud_unverified);
                    match resolve_gemini_cli_oauth_candidates(coord, pref_aud.as_deref()) {
                        Ok(cands) => {
                            match refresh_token_auto_match_with_cache(
                                coord,
                                relay.as_ref(),
                                &landing,
                                &iso,
                                &cands,
                                rt,
                                false,
                            )
                            .await
                            {
                                Ok((tok, _)) => {
                                    let new_exp = Utc::now().timestamp() + tok.expires_in;
                                    active_tok = Some(tok.access_token.clone());
                                    refreshed_bundle = Some((
                                        tok.access_token,
                                        tok.refresh_token,
                                        tok.id_token,
                                        new_exp,
                                    ));
                                }
                                Err(e) => bg_refresh_err = Some(e),
                            }
                        }
                        Err(e) => {
                            let safe_msg = HubEventLogger::redact_secrets(&e.to_string());
                            HubEventLogger::default_logger().warn(
                                "ACCOUNT",
                                format!(
                                    "后台跳过 Gemini CLI 账号 ({}) 续期：{safe_msg}",
                                    acct.email
                                ),
                            );
                            return false;
                        }
                    }
                }
                PLATFORM_KIRO => {
                    let reg = acct.provider_meta.get("idc_region").map(String::as_str);
                    let cid = acct.extra_secret_field("kiro_client_id");
                    let csec = acct.extra_secret_field("kiro_client_secret");
                    match refresh_kiro_access_token(
                        &coord.connector,
                        relay.as_ref(),
                        &landing,
                        &iso,
                        rt,
                        reg,
                        cid.as_deref(),
                        csec.as_deref(),
                        None,
                    )
                    .await
                    {
                        Ok((at, rt_new, exp_in)) => {
                            let new_exp = Utc::now().timestamp() + exp_in;
                            active_tok = Some(at.clone());
                            refreshed_bundle = Some((at, rt_new, None, new_exp));
                        }
                        Err(e) => bg_refresh_err = Some(e),
                    }
                }
                PLATFORM_CODEBUDDY => {
                    let reg = normalize_codebuddy_region(
                        acct.provider_meta.get("region_edition").map(String::as_str),
                    );
                    match refresh_codebuddy_access_token(
                        &coord.connector,
                        relay.as_ref(),
                        &landing,
                        &iso,
                        &reg,
                        rt,
                    )
                    .await
                    {
                        Ok(tok) => {
                            active_tok = Some(tok.access_token.clone());
                            refreshed_bundle =
                                Some((tok.access_token, tok.refresh_token, None, tok.expiry_timestamp));
                        }
                        Err(e) => bg_refresh_err = Some(e),
                    }
                }
                _ => {}
            }
            if let Some(err) = bg_refresh_err {
                let direct_hint = if landing.protocol == aph_core::ProxyProtocol::DIRECT_PHYSICAL {
                    "（当前绑定物理直连通道，若无法直连官方接口请改绑代理节点）"
                } else {
                    ""
                };
                match err {
                    OAuthError::Revoked(msg) => {
                        let safe_msg = HubEventLogger::redact_secrets(&msg);
                        mark_account_status_err(coord, &acct.id, "revoked", &safe_msg);
                        HubEventLogger::default_logger().warn(
                            "ACCOUNT",
                            format!(
                                "后台刷新检测到 {} 账号 ({}) Refresh Token 已吊销：{safe_msg}",
                                platform_display_name(platform),
                                acct.email
                            ),
                        );
                        return true;
                    }
                    OAuthError::RateLimited(msg) => {
                        let _ = record_platform_rate_limit_429(platform);
                        let safe_msg = HubEventLogger::redact_secrets(&msg);
                        HubEventLogger::default_logger().warn(
                            "ACCOUNT",
                            format!(
                                "后台刷新 {} 触发限流 429，已进入指数退避冷却：{safe_msg}",
                                platform_display_name(platform)
                            ),
                        );
                        return false;
                    }
                    other => {
                        let safe_msg = HubEventLogger::redact_secrets(&format!("{other}{direct_hint}"));
                        mark_account_status_err(coord, &acct.id, "valid", &safe_msg);
                        HubEventLogger::default_logger().warn(
                            "ACCOUNT",
                            format!(
                                "后台{}{} 账号 ({}) 失败（出口={}）：{safe_msg}",
                                if is_keepalive { "休眠保活 " } else { "刷新 " },
                                platform_display_name(platform),
                                acct.email,
                                landing.name
                            ),
                        );
                        return true;
                    }
                }
            }
            if active_tok.is_some() {
                detail_res = fetch_platform_quota_detailed(
                    coord,
                    platform,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    active_tok.as_deref(),
                    &acct.provider_meta,
                )
                .await;
            }
        }
    }

    if let Ok(detail) = detail_res {
        let had_refresh = refreshed_bundle.is_some();
        if detail.quota.is_some() || detail.banned || had_refresh {
            let mut updated_clone = None;
            let mut saved = false;
            {
                let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(target) = d.accounts.iter_mut().find(|a| a.id == acct.id) {
                    if let Some((at, rt, idt, exp)) = refreshed_bundle {
                        target.access_token = Some(at);
                        if rt.is_some() {
                            target.refresh_token = rt;
                        }
                        if idt.is_some() {
                            target.id_token = idt;
                        }
                        target.expiry_timestamp = exp;
                        target.last_refreshed_at = Some(Local::now().fixed_offset());
                        if !target.status.eq_ignore_ascii_case("banned") {
                            target.status = "valid".to_string();
                            target.last_error = None;
                        }
                    }
                    if let Some(q) = detail.quota {
                        if q.plan_tier.is_some() {
                            target.plan_tier = q.plan_tier.clone();
                        }
                        target.quota = Some(q);
                    }
                    if detail.banned {
                        target.status = "banned".to_string();
                        target.last_error = detail
                            .ban_reason
                            .or_else(|| Some("上游返回账号已封禁 (BANNED)".to_string()));
                    }
                    updated_clone = Some(target.clone());
                    let _ = coord.store.save(&d);
                    saved = true;
                }
            }
            if had_refresh {
                if is_keepalive {
                    HubEventLogger::default_logger().info(
                        "ACCOUNT",
                        format!(
                            "{} 休眠号 7 天保活刷新成功：{}（出口={}）",
                            platform_display_name(platform),
                            acct.email,
                            landing.name
                        ),
                    );
                }
                if let Some(ref updated) = updated_clone {
                    let _ = sync_rotated_token_to_local_disk_if_active(
                        coord,
                        platform,
                        updated,
                        orig_rt.as_deref(),
                        orig_at.as_deref(),
                    );
                }
            }
            if saved {
                coord.bump_revision();
                return true;
            }
        }
    }
    false
}
