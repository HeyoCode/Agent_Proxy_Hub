//! 多应用账号管理统一 REST API 与后台定时配额刷新（Phase 1：Codex / ChatGPT + Claude Code + Gemini CLI，并兼容 Antigravity）
//! - 统一路由前缀：`/api/accounts/platforms` 与 `/api/accounts/{platform}/...`
//! - 换码、Device Code 轮询、Refresh 续期与官方配额查询全部经由该账号的 `bound_node_id` 物理网卡直绑隔离发出

use crate::accounts_api::{
    best_effort_fetch_agy_quota, exchange_code_auto_match, refresh_token_auto_match,
    resolve_oauth_candidates, resolve_route_for_seat, upsert_account_locked,
};
use crate::coordinator::{build_effective_seats, HubCoordinator, OAuthSessionRecord};
use crate::requests::*;
use crate::server::open_url_in_default_browser;
use aph_apps::{
    build_claude_oauth_authorize_url, build_codex_oauth_authorize_url,
    build_google_oauth_authorize_url, decode_jwt_email_unverified, exchange_claude_auth_code,
    exchange_codex_auth_code, extract_codex_jwt_claims, fetch_claude_plan_and_quota,
    fetch_codex_plan_and_quota, fetch_google_userinfo, generate_pkce_pair,
    list_phase1_platform_capabilities, normalize_platform_id, normalize_totp_secret,
    parse_manual_oauth_callback, parse_platform_import_batch, platform_display_name,
    platform_primary_seat_id, poll_codex_device_auth, prepare_isolated_gemini_cli_home,
    read_local_claude_credential, read_local_codex_credential, read_local_gemini_cli_credential,
    refresh_claude_access_token, refresh_codex_access_token, start_codex_device_auth,
    write_local_claude_credential, write_local_codex_credential, write_local_gemini_cli_credential,
    CodexDevicePollOutcome, OAuthError, CODEX_DEVICE_REDIRECT_URI, CODEX_OAUTH_CALLBACK_PORT,
    PLATFORM_ANTIGRAVITY, PLATFORM_CLAUDE, PLATFORM_CODEX, PLATFORM_GEMINI_CLI,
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
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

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

fn require_platform(raw: &str) -> Result<&'static str, ApiResult> {
    normalize_platform_id(raw).ok_or_else(|| {
        err_json(
            StatusCode::BAD_REQUEST,
            format!("暂不支持该账号管理平台: {raw}（当前支持 antigravity / codex / claude / gemini-cli）"),
        )
    })
}

async fn best_effort_fetch_platform_quota(
    coord: &HubCoordinator,
    platform: &str,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    access_token: Option<&str>,
    meta: &BTreeMap<String, String>,
) -> Option<AccountQuotaSnapshot> {
    if coord
        .oauth_endpoint_override
        .lock()
        .ok()
        .is_some_and(|g| g.is_some())
    {
        return None;
    }
    let tok = access_token.map(str::trim).filter(|s| !s.is_empty())?;
    match platform {
        PLATFORM_CODEX => {
            let aid = meta.get("chatgpt_account_id").map(String::as_str);
            tokio::time::timeout(
                Duration::from_secs(8),
                fetch_codex_plan_and_quota(&coord.connector, relay, landing, iso, tok, aid),
            )
            .await
            .ok()
            .flatten()
        }
        PLATFORM_CLAUDE => tokio::time::timeout(
            Duration::from_secs(8),
            fetch_claude_plan_and_quota(&coord.connector, relay, landing, iso, tok),
        )
        .await
        .ok()
        .flatten(),
        PLATFORM_GEMINI_CLI | PLATFORM_ANTIGRAVITY => {
            best_effort_fetch_agy_quota(coord, relay, landing, iso, Some(tok)).await
        }
        _ => None,
    }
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

    let (saved, pool) = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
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
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return err_json(StatusCode::BAD_REQUEST, "自定义 Base URL 必须以 http:// 或 https:// 开头");
        }
        meta.insert("api_base_url".to_string(), base.to_string());
    }
    if let Some(model) = req
        .model_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        meta.insert("model_override".to_string(), model.to_string());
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
    let items = parse_platform_import_batch(platform, &req.raw_text);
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

    let parsed = parse_platform_import_batch(platform, &req.raw_text);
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
            meta.insert("api_base_url".to_string(), base.clone());
        }

        let mut email = item.email.clone();
        let mut display_name = None;
        let mut access_token = item.access_token.clone();
        let mut refresh_token = item.refresh_token.clone();
        let mut id_token = item.id_token.clone();
        let mut expiry_ts = 0i64;
        let mut status = if item.auth_mode == "api_key" || !skip_verify {
            "valid".to_string()
        } else {
            "unverified".to_string()
        };
        let mut plan_tier = if item.auth_mode == "api_key" {
            Some("API KEY".to_string())
        } else {
            None
        };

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
                        let cands = match resolve_oauth_candidates(&coord) {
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
                        match refresh_token_auto_match(&coord, relay.as_ref(), &landing, &iso, &cands, rt).await {
                            Ok((tok, cfg)) => {
                                let jwt_hint = tok.id_token.as_deref().and_then(decode_jwt_email_unverified);
                                let ui = fetch_google_userinfo(&coord.connector, relay.as_ref(), &landing, &iso, &cfg, &tok.access_token).await.ok();
                                if email.is_none() {
                                    email = ui.as_ref().map(|u| u.email.clone()).or_else(|| jwt_hint.as_ref().map(|(e, _)| e.clone()));
                                }
                                display_name = ui.and_then(|u| u.display_name).or_else(|| jwt_hint.and_then(|(_, n)| n));
                                access_token = Some(tok.access_token);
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

        let saved = {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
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
            acct.provider_meta.insert("api_base_url".to_string(), trimmed.to_string());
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
    AxumPath((_raw_platform, id)): AxumPath<(String, String)>,
) -> ApiResult {
    crate::accounts_api::api_delete_agy_account(State(coord), AxumPath(id)).await
}

// ==================== 6. 单账号检活刷新（经账号独立出口直出） ====================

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

    let acct_snap = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(a) = d.accounts.iter().find(|a| a.id == id) else {
            return err_json(StatusCode::NOT_FOUND, "未找到指定账号");
        };
        a.clone()
    };
    if acct_snap.auth_mode.eq_ignore_ascii_case("api_key") {
        let pool = {
            let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            coord.build_platform_pool_summary(&d, platform)
        };
        let dto = pool.accounts.into_iter().find(|a| a.id == id).unwrap_or_default();
        return ok_json(json!({ "ok": true, "nodeName": "API Key 档案", "account": dto }));
    }

    let seat_id = platform_primary_seat_id(platform);
    let (landing, relay, iso) = match resolve_route_for_seat(&coord, seat_id, acct_snap.bound_node_id.as_deref()) {
        Ok(r) => r,
        Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
    };

    let rt = acct_snap.refresh_token.clone().filter(|s| !s.trim().is_empty());
    let now_ts = Utc::now().timestamp();
    let mut new_at = acct_snap.access_token.clone();
    let mut new_rt = rt.clone();
    let mut new_idt = acct_snap.id_token.clone();
    let mut new_exp = acct_snap.expiry_timestamp;
    let mut new_email: Option<String> = None;
    let mut new_meta = acct_snap.provider_meta.clone();

    if let Some(ref refresh_tok) = rt {
        match platform {
            PLATFORM_CODEX => {
                match refresh_codex_access_token(&coord.connector, relay.as_ref(), &landing, &iso, refresh_tok, None).await {
                    Ok(tok) => {
                        let claims = extract_codex_jwt_claims(tok.id_token.as_deref(), Some(&tok.access_token));
                        new_email = claims.email;
                        if let Some(aid) = claims.chatgpt_account_id {
                            new_meta.insert("chatgpt_account_id".to_string(), aid);
                        }
                        new_at = Some(tok.access_token);
                        if tok.refresh_token.is_some() {
                            new_rt = tok.refresh_token;
                        }
                        if tok.id_token.is_some() {
                            new_idt = tok.id_token;
                        }
                        new_exp = now_ts + tok.expires_in;
                    }
                    Err(OAuthError::Revoked(msg)) => {
                        mark_account_status_err(&coord, &id, "revoked", &msg);
                        return err_json(StatusCode::UNAUTHORIZED, msg);
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        mark_account_status_err(&coord, &id, "valid", &msg);
                        return err_json(StatusCode::BAD_GATEWAY, msg);
                    }
                }
            }
            PLATFORM_CLAUDE => {
                match refresh_claude_access_token(&coord.connector, relay.as_ref(), &landing, &iso, refresh_tok, None).await {
                    Ok((tok, em, org)) => {
                        new_email = em;
                        if let Some(o) = org {
                            new_meta.insert("org_uuid".to_string(), o);
                        }
                        new_at = Some(tok.access_token);
                        if tok.refresh_token.is_some() {
                            new_rt = tok.refresh_token;
                        }
                        new_exp = now_ts + tok.expires_in;
                    }
                    Err(OAuthError::Revoked(msg)) => {
                        mark_account_status_err(&coord, &id, "revoked", &msg);
                        return err_json(StatusCode::UNAUTHORIZED, msg);
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        mark_account_status_err(&coord, &id, "valid", &msg);
                        return err_json(StatusCode::BAD_GATEWAY, msg);
                    }
                }
            }
            PLATFORM_GEMINI_CLI => {
                let cands = match resolve_oauth_candidates(&coord) {
                    Ok(c) => c,
                    Err(e) => return err_json(StatusCode::PRECONDITION_REQUIRED, e.to_string()),
                };
                match refresh_token_auto_match(&coord, relay.as_ref(), &landing, &iso, &cands, refresh_tok).await {
                    Ok((tok, cfg)) => {
                        let ui = fetch_google_userinfo(&coord.connector, relay.as_ref(), &landing, &iso, &cfg, &tok.access_token).await.ok();
                        new_email = ui.map(|u| u.email);
                        new_at = Some(tok.access_token);
                        if tok.id_token.is_some() {
                            new_idt = tok.id_token;
                        }
                        new_exp = now_ts + tok.expires_in;
                    }
                    Err(OAuthError::Revoked(msg)) => {
                        mark_account_status_err(&coord, &id, "revoked", &msg);
                        return err_json(StatusCode::UNAUTHORIZED, msg);
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        mark_account_status_err(&coord, &id, "valid", &msg);
                        return err_json(StatusCode::BAD_GATEWAY, msg);
                    }
                }
            }
            _ => {}
        }
    }

    let quota_snap = best_effort_fetch_platform_quota(
        &coord,
        platform,
        relay.as_ref(),
        &landing,
        &iso,
        new_at.as_deref(),
        &new_meta,
    )
    .await;

    let dto = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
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
            acct.provider_meta = new_meta;
            if let Some(q) = quota_snap {
                if q.plan_tier.is_some() {
                    acct.plan_tier = q.plan_tier.clone();
                }
                acct.quota = Some(q);
            }
            acct.status = "valid".to_string();
            acct.last_error = None;
            acct.last_refreshed_at = Some(Local::now().fixed_offset());
            let _ = coord.store.save(&d);
        }
        let pool = coord.build_platform_pool_summary(&d, platform);
        pool.accounts.into_iter().find(|a| a.id == id).unwrap_or_default()
    };
    coord.bump_revision();
    ok_json(json!({ "ok": true, "nodeName": landing.name, "account": dto }))
}

fn mark_account_status_err(coord: &HubCoordinator, id: &str, status: &str, msg: &str) {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) {
        acct.status = status.to_string();
        acct.last_error = Some(msg.to_string());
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
    let sync_seat_node = req.sync_seat_node.unwrap_or(true);
    let reset_usage_anchor = req.reset_usage_anchor.unwrap_or(false);
    let launch_terminal = req.launch_terminal.unwrap_or(false);
    let isolated_home = req.isolated_home.unwrap_or(false) && platform == PLATFORM_GEMINI_CLI;

    let mut target_acct = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(a) = d.accounts.iter().find(|a| a.id == id).cloned() else {
            return err_json(StatusCode::NOT_FOUND, "未找到指定账号");
        };
        a
    };

    let seat_id = platform_primary_seat_id(platform);
    let (landing, relay, iso) = match resolve_route_for_seat(&coord, seat_id, target_acct.bound_node_id.as_deref()) {
        Ok(r) => r,
        Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
    };

    let mut steps: Vec<Value> = Vec::new();
    let now_ts = Utc::now().timestamp();

    // 若为 OAuth 模式且 Access Token 已过期或不足 3 分钟，切号前先走专属节点续期
    if !target_acct.auth_mode.eq_ignore_ascii_case("api_key") {
        let needs_refresh = target_acct
            .access_token
            .as_deref()
            .map(str::trim)
            .is_none_or(|s| s.is_empty())
            || (target_acct.expiry_timestamp > 0 && target_acct.expiry_timestamp <= now_ts + 180);
        if needs_refresh {
            if let Some(ref rt) = target_acct.refresh_token.clone().filter(|s| !s.trim().is_empty()) {
                match platform {
                    PLATFORM_CODEX => {
                        if let Ok(tok) = refresh_codex_access_token(&coord.connector, relay.as_ref(), &landing, &iso, rt, None).await {
                            target_acct.access_token = Some(tok.access_token);
                            if tok.refresh_token.is_some() {
                                target_acct.refresh_token = tok.refresh_token;
                            }
                            if tok.id_token.is_some() {
                                target_acct.id_token = tok.id_token;
                            }
                            target_acct.expiry_timestamp = now_ts + tok.expires_in;
                            steps.push(json!({ "step": "refresh", "ok": true, "detail": format!("已通过「{}」续期 Codex Token", landing.name) }));
                        }
                    }
                    PLATFORM_CLAUDE => {
                        if let Ok((tok, _, _)) = refresh_claude_access_token(&coord.connector, relay.as_ref(), &landing, &iso, rt, None).await {
                            target_acct.access_token = Some(tok.access_token);
                            if tok.refresh_token.is_some() {
                                target_acct.refresh_token = tok.refresh_token;
                            }
                            target_acct.expiry_timestamp = now_ts + tok.expires_in;
                            steps.push(json!({ "step": "refresh", "ok": true, "detail": format!("已通过「{}」续期 Claude Token", landing.name) }));
                        }
                    }
                    PLATFORM_GEMINI_CLI => {
                        if let Ok(cands) = resolve_oauth_candidates(&coord) {
                            if let Ok((tok, _)) = refresh_token_auto_match(&coord, relay.as_ref(), &landing, &iso, &cands, rt).await {
                                target_acct.access_token = Some(tok.access_token);
                                if tok.id_token.is_some() {
                                    target_acct.id_token = tok.id_token;
                                }
                                target_acct.expiry_timestamp = now_ts + tok.expires_in;
                                steps.push(json!({ "step": "refresh", "ok": true, "detail": format!("已通过「{}」续期 Google Token", landing.name) }));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // 写入本地凭据（或准备 Gemini CLI 隔离目录）
    let write_keyring = coord.custom_user_home.is_none();
    let mut isolated_profile_path: Option<String> = None;
    let written_targets = if isolated_home {
        let hub_dir = coord
            .store
            .state_path()
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(aph_core::default_hub_home_dir);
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
        let res = match platform {
            PLATFORM_CODEX => write_local_codex_credential(&target_acct, coord.custom_user_home.as_deref()),
            PLATFORM_CLAUDE => write_local_claude_credential(&target_acct, coord.custom_user_home.as_deref(), write_keyring),
            PLATFORM_GEMINI_CLI => write_local_gemini_cli_credential(&target_acct, coord.custom_user_home.as_deref()),
            _ => Err("不支持的平台".to_string()),
        };
        match res {
            Ok(t) => {
                steps.push(json!({ "step": "write", "ok": true, "detail": format!("已原子写入：{}", t.join(" + ")) }));
                t
            }
            Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, format!("写入凭据失败：{e}")),
        }
    };

    // 同步席位绑定线路与重置统计锚点
    let launch_seat_opt = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(a) = d.accounts.iter_mut().find(|a| a.id == id) {
            a.access_token = target_acct.access_token.clone();
            a.refresh_token = target_acct.refresh_token.clone();
            a.id_token = target_acct.id_token.clone();
            a.expiry_timestamp = target_acct.expiry_timestamp;
            a.last_switched_at = Some(Local::now().fixed_offset());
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
            let (ok, msg) = coord.takeover_service.launch_with_proxy(
                seat,
                isolated_profile_path.as_deref(),
                None,
                None,
                iso.inject_web_rtc_guard,
                exit_tz,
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
    ok_json(json!({
        "ok": true,
        "switchedEmail": target_acct.email,
        "nodeName": landing.name,
        "writtenTargets": written_targets,
        "launched": launched,
        "message": launch_msg,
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
        let v4 = TcpListener::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, p)))
            .await
            .map_err(|_| {
                format!(
                    "本地回调端口 {p} 已被占用（可能正在运行 codex login）。请关闭占用进程，或直接使用右侧「Device Code 授权」（无需本地端口）。"
                )
            })?;
        let v6 = TcpListener::bind(SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, p, 0, 0)))
            .await
            .ok();
        return Ok((Some(v4), v6, p, format!("http://localhost:{p}{callback_path}")));
    }

    let (first, is_v6) = match TcpListener::bind(SocketAddr::V6(SocketAddrV6::new(
        Ipv6Addr::LOCALHOST,
        0,
        0,
        0,
    )))
    .await
    {
        Ok(l) => (l, true),
        Err(_) => (
            TcpListener::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
                .await
                .map_err(|e| format!("绑定本地 OAuth 环回监听失败: {e}"))?,
            false,
        ),
    };
    let port = first.local_addr().map_err(|e| e.to_string())?.port();
    let other = if is_v6 {
        TcpListener::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)))
            .await
            .ok()
    } else {
        TcpListener::bind(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::LOCALHOST,
            port,
            0,
            0,
        )))
        .await
        .ok()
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
    let (platform, expected_state, redirect_uri, code_verifier, bound_node_id, label) = {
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
                let cands = resolve_oauth_candidates(&coord).map_err(|e| e.to_string())?;
                let (tok, cfg) = exchange_code_auto_match(
                    &coord,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &cands,
                    &code,
                    &redirect_uri,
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
            _ => return Err("该平台不支持此 OAuth 换码路径".to_string()),
        };

        let quota_snap = best_effort_fetch_platform_quota(
            &coord,
            &platform,
            relay.as_ref(),
            &landing,
            &iso,
            at.as_deref(),
            &meta,
        )
        .await;
        if let Some(qt) = quota_snap.as_ref().and_then(|q| q.plan_tier.clone()) {
            plan_tier = Some(qt);
        }

        let acct = ManagedAccount {
            id: format!("acct_{}", new_short_hex(8)),
            platform: platform.clone(),
            email,
            display_name,
            label,
            source: src,
            auth_mode: "oauth".to_string(),
            provider_meta: meta,
            plan_tier,
            quota: quota_snap,
            refresh_token: rt,
            access_token: at,
            id_token: idt,
            expiry_timestamp: exp,
            bound_node_id,
            status: "valid".to_string(),
            last_refreshed_at: Some(Local::now().fixed_offset()),
            ..ManagedAccount::default()
        };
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

    // 分支 B：标准 OAuth PKCE / 双栈本地环回监听
    let (fixed_port, cb_path) = match platform {
        PLATFORM_CODEX => (Some(CODEX_OAUTH_CALLBACK_PORT), "/auth/callback"),
        PLATFORM_CLAUDE => (None, "/callback"),
        _ => (None, "/oauth-callback"),
    };
    let (v4, v6, listen_port, redirect_uri) = match bind_loopback_for_platform(fixed_port, cb_path).await {
        Ok(b) => b,
        Err(e) => return err_json(StatusCode::CONFLICT, e),
    };

    let session_id = format!("oauth_{}", new_short_hex(12));
    let state_token = format!("{}{}", new_short_hex(32), new_short_hex(32));
    let (verifier, challenge) = generate_pkce_pair();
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
            let cands = match resolve_oauth_candidates(&coord) {
                Ok(c) => c,
                Err(e) => return err_json(StatusCode::PRECONDITION_REQUIRED, e.to_string()),
            };
            let cid = cands[0].client_id.clone();
            match build_google_oauth_authorize_url(&cid, &redirect_uri, &state_token) {
                Ok(u) => (u, cid),
                Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e),
            }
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
        user_code: None,
        verification_url: None,
        device_auth_id: None,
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
    let expected_path = cb_path.to_string();
    tokio::spawn(async move {
        let timeout = tokio::time::sleep(Duration::from_secs(10 * 60));
        tokio::pin!(timeout);
        loop {
            let accepted = tokio::select! {
                _ = bg_ct.cancelled() => break,
                _ = bg_coord.shutdown_token.cancelled() => break,
                _ = &mut timeout => {
                    mark_multi_oauth_error(&bg_coord, &bg_sid, "OAuth 授权监听已超时（10 分钟），请重新发起");
                    break;
                }
                res = async {
                    match v4.as_ref() {
                        Some(l) => l.accept().await.ok().map(|(s, _)| s),
                        None => std::future::pending().await,
                    }
                } => res,
                res = async {
                    match v6.as_ref() {
                        Some(l) => l.accept().await.ok().map(|(s, _)| s),
                        None => std::future::pending().await,
                    }
                } => res,
            };
            if let Some(mut stream) = accepted {
                if let Some(outcome) = read_and_respond_callback(&mut stream, listen_port, &expected_path, &bg_state).await {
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
        }
    });

    ok_json(json!({
        "sessionId": session_id,
        "mode": "oauth",
        "authUrl": auth_url,
        "redirectUri": redirect_uri,
        "status": "pending",
        "message": initial_msg,
    }))
}

async fn read_and_respond_callback(
    stream: &mut tokio::net::TcpStream,
    port: u16,
    expected_path: &str,
    expected_state: &str,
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
    match parse_manual_oauth_callback(&full) {
        Ok((code, state)) => {
            if state.as_deref() != Some(expected_state) {
                let html = "<!doctype html><meta charset='utf-8'><body style='background:#0d1117;color:#f87171;font-family:sans-serif;text-align:center;padding:50px;'><h2>❌ State 校验失败</h2><p>请返回 Agent Proxy Hub 重新发起授权。</p></body>";
                let resp = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len());
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.flush().await;
                return Some(Err("CSRF state 校验失败".to_string()));
            }
            let html = "<!doctype html><meta charset='utf-8'><body style='background:#0d1117;color:#4ade80;font-family:sans-serif;text-align:center;padding:50px;'><h2>✅ 授权成功！</h2><p style='color:#cbd5e1;'>您可以关闭此窗口返回 Agent Proxy Hub。</p><script>setTimeout(function(){window.close();},1800);</script></body>";
            let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len());
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            Some(Ok((code, state)))
        }
        Err(e) => {
            let html = format!("<!doctype html><meta charset='utf-8'><body style='background:#0d1117;color:#f87171;font-family:sans-serif;text-align:center;padding:50px;'><h2>❌ 授权未完成</h2><p style='color:#cbd5e1;'>{e}</p></body>");
            let resp = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len());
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
    let (code, state) = match parse_manual_oauth_callback(&req.callback_input) {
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

// ==================== 9. 后台定时静默刷新（Codex / Claude Code / Gemini CLI） ====================

pub async fn refresh_due_multi_platform_accounts_background(coord: &Arc<HubCoordinator>) -> bool {
    let due_list = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let mins = d.preferences.account_quota_refresh_minutes;
        if mins <= 0 || d.accounts.is_empty() {
            return false;
        }
        let all = d.preferences.account_quota_refresh_all;
        let now_ts = Utc::now().timestamp();
        let wait_secs = (i64::from(mins.clamp(1, 120)) * 60).max(60);

        let mut list: Vec<(bool, String, ManagedAccount)> = Vec::new();
        for p in [PLATFORM_CODEX, PLATFORM_CLAUDE, PLATFORM_GEMINI_CLI] {
            let local = coord.read_cached_platform_local_cred(p);
            let active_email = local.as_ref().map(|c| c.email.as_str());
            let active_rt = local.as_ref().and_then(|c| c.refresh_token.as_deref());
            for a in &d.accounts {
                if normalize_platform_id(&a.platform) != Some(p) {
                    continue;
                }
                if a.status.eq_ignore_ascii_case("revoked") || a.auth_mode.eq_ignore_ascii_case("api_key") {
                    continue;
                }
                let is_active = active_rt
                    .filter(|s| !s.is_empty())
                    .zip(a.refresh_token.as_deref().filter(|s| !s.is_empty()))
                    .is_some_and(|(x, y)| x == y)
                    || active_email
                        .filter(|s| !s.trim().is_empty())
                        .is_some_and(|e| e.eq_ignore_ascii_case(&a.email));
                if !all && !is_active {
                    continue;
                }
                let last_sync = a
                    .quota
                    .as_ref()
                    .and_then(|q| q.fetched_at)
                    .map(|dt| dt.timestamp())
                    .unwrap_or(0);
                if now_ts - last_sync < wait_secs {
                    continue;
                }
                list.push((is_active, p.to_string(), a.clone()));
            }
        }
        list.sort_by_key(|item| !item.0);
        list
    };

    if due_list.is_empty() {
        return false;
    }

    let mut changed = false;
    for (idx, (_is_active, platform, acct)) in due_list.into_iter().enumerate() {
        if coord.shutdown_token.is_cancelled() {
            break;
        }
        if idx > 0 {
            tokio::time::sleep(Duration::from_millis(800)).await;
        }
        let seat_id = platform_primary_seat_id(&platform);
        let Ok((landing, relay, iso)) = resolve_route_for_seat(coord, seat_id, acct.bound_node_id.as_deref()) else {
            continue;
        };
        let now_ts = Utc::now().timestamp();
        let mut active_tok = acct
            .access_token
            .clone()
            .filter(|s| !s.trim().is_empty() && (acct.expiry_timestamp == 0 || acct.expiry_timestamp > now_ts + 120));
        let mut refreshed_bundle: Option<(String, Option<String>, Option<String>, i64)> = None;

        let mut quota_snap = if active_tok.is_some() {
            best_effort_fetch_platform_quota(
                coord,
                &platform,
                relay.as_ref(),
                &landing,
                &iso,
                active_tok.as_deref(),
                &acct.provider_meta,
            )
            .await
        } else {
            None
        };

        if quota_snap.is_none() {
            if let Some(ref rt) = acct.refresh_token.as_deref().filter(|s| !s.trim().is_empty()) {
                match platform.as_str() {
                    PLATFORM_CODEX => {
                        if let Ok(tok) = refresh_codex_access_token(&coord.connector, relay.as_ref(), &landing, &iso, rt, None).await {
                            let new_exp = Utc::now().timestamp() + tok.expires_in;
                            active_tok = Some(tok.access_token.clone());
                            refreshed_bundle = Some((tok.access_token, tok.refresh_token, tok.id_token, new_exp));
                        }
                    }
                    PLATFORM_CLAUDE => {
                        if let Ok((tok, _, _)) = refresh_claude_access_token(&coord.connector, relay.as_ref(), &landing, &iso, rt, None).await {
                            let new_exp = Utc::now().timestamp() + tok.expires_in;
                            active_tok = Some(tok.access_token.clone());
                            refreshed_bundle = Some((tok.access_token, tok.refresh_token, None, new_exp));
                        }
                    }
                    PLATFORM_GEMINI_CLI => {
                        if let Ok(cands) = resolve_oauth_candidates(coord) {
                            if let Ok((tok, _)) = refresh_token_auto_match(coord, relay.as_ref(), &landing, &iso, &cands, rt).await {
                                let new_exp = Utc::now().timestamp() + tok.expires_in;
                                active_tok = Some(tok.access_token.clone());
                                refreshed_bundle = Some((tok.access_token, tok.refresh_token, tok.id_token, new_exp));
                            }
                        }
                    }
                    _ => {}
                }
                if active_tok.is_some() {
                    quota_snap = best_effort_fetch_platform_quota(
                        coord,
                        &platform,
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

        if quota_snap.is_some() || refreshed_bundle.is_some() {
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
                }
                if let Some(q) = quota_snap {
                    if q.plan_tier.is_some() {
                        target.plan_tier = q.plan_tier.clone();
                    }
                    target.quota = Some(q);
                }
                let _ = coord.store.save(&d);
                changed = true;
            }
            drop(d);
            coord.bump_revision();
        }
    }
    changed
}
