//! Antigravity 多账号池、Google OAuth 2.0 环回授权、按需加密凭据查询（密码/2FA）与一键专线切号 REST API 处理器。

use crate::coordinator::{build_effective_seats, HubCoordinator, OAuthSessionRecord};
use crate::requests::*;
use crate::server::open_url_in_default_browser;
use aph_apps::{
    build_google_oauth_authorize_url, decode_jwt_email_unverified,
    discover_local_antigravity_oauth_candidates, exchange_google_auth_code,
    fetch_google_userinfo, generate_totp_now, is_canonical_agy_quota_snapshot,
    normalize_totp_secret, parse_account_import_batch, parse_manual_oauth_callback,
    prioritize_oauth_candidates_by_client_id, probe_antigravity_cloudcode_state,
    probe_antigravity_cloudcode_state_with_endpoints, read_local_antigravity_credential,
    refresh_google_access_token, resolve_gemini_cli_oauth_client_candidates,
    resolve_oauth_client_candidates, write_local_antigravity_credential, AgyCloudCodeProbeOutcome,
    AntigravityTokenBundle, OAuthClientConfig, OAuthError, OAuthTokenResponse,
};
use aph_core::{
    new_short_hex, utc_now_fixed, AccountSecretsDto, HubEventLogger, IsolationSettings,
    ManagedAccount, ProxyNode, SeatQuotaRule,
};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{Duration as ChronoDuration, Local, Utc};
use serde_json::{json, Value};
use std::net::SocketAddr;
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

pub(crate) fn resolve_oauth_candidates(coord: &HubCoordinator) -> Result<Vec<OAuthClientConfig>, OAuthError> {
    let (cid, csec, custom_exe) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let exe = d
            .seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case("agy"))
            .and_then(|s| s.custom_executable_path.clone());
        (
            d.preferences.agy_oauth_client_id.clone(),
            d.preferences.agy_oauth_client_secret.clone(),
            exe,
        )
    };
    let mut list = match resolve_oauth_client_candidates(
        cid.as_deref(),
        csec.as_deref(),
        custom_exe.as_deref(),
    ) {
        Ok(c) => c,
        Err(e) => {
            if let Ok(guard) = coord.oauth_endpoint_override.lock() {
                if guard.is_some() {
                    vec![OAuthClientConfig {
                        client_id: "test-client-id".to_string(),
                        client_secret: "test-client-secret".to_string(),
                        token_endpoint_override: None,
                        userinfo_endpoint_override: None,
                    }]
                } else {
                    return Err(e);
                }
            } else {
                return Err(e);
            }
        }
    };
    if let Ok(guard) = coord.oauth_endpoint_override.lock() {
        if let Some((ref tok_ep, ref ui_ep)) = *guard {
            for c in &mut list {
                c.token_endpoint_override = Some(tok_ep.clone());
                c.userinfo_endpoint_override = Some(ui_ep.clone());
            }
        }
    }
    Ok(list)
}

/// 解析 Gemini CLI 专属 OAuth 客户端候选：
/// 1. 优先环境变量 / `~/.agent-proxy-hub/gemini_cli_oauth_client.json` / `~/.gemini/oauth_client.json` / 本机已安装 `@google/gemini-cli` 自动探测；
/// 2. 追加 Antigravity 候选作为历史兼容兜底（去重，隔离 `custom_user_home` 模式下不穿透宿主 Antigravity 安装目录）；
/// 3. 若账号 `id_token` 已明确给出 `aud`（`preferred_client_id`）：
///    - 候选包含该 `aud` 时将其提至首位；
///    - 候选均不匹配该 `aud`（且非测试期 Mock 占位兜底）时直接返回 `ConfigMissing`，防止拿 Antigravity Client 盲刷导致健康账号被误标 `revoked`；
/// 4. 绝不覆写 `preferences.agy_oauth_client_id/secret`。
pub(crate) fn resolve_gemini_cli_oauth_candidates(
    coord: &HubCoordinator,
    preferred_client_id: Option<&str>,
) -> Result<Vec<OAuthClientConfig>, OAuthError> {
    let (gemini_exe, pref_agy_pair) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let exe = d
            .seats
            .iter()
            .find(|s| {
                s.id.eq_ignore_ascii_case("gemini-cli") || s.id.eq_ignore_ascii_case("gemini")
            })
            .and_then(|s| s.custom_executable_path.clone());
        let agy_pair = match (
            d.preferences
                .agy_oauth_client_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            d.preferences
                .agy_oauth_client_secret
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            (Some(cid), Some(csec)) => Some((cid.to_string(), csec.to_string())),
            _ => None,
        };
        (exe, agy_pair)
    };

    let mut list: Vec<OAuthClientConfig> = Vec::new();
    let mut first_err: Option<OAuthError> = None;

    match resolve_gemini_cli_oauth_client_candidates(
        gemini_exe.as_deref(),
        coord.custom_user_home.as_deref(),
        preferred_client_id,
    ) {
        Ok(cands) => {
            for cfg in cands {
                if !list
                    .iter()
                    .any(|p| p.client_id == cfg.client_id && p.client_secret == cfg.client_secret)
                {
                    list.push(cfg);
                }
            }
        }
        Err(e) => first_err = Some(e),
    }

    // 兼容历史由 Antigravity OAuth 签发的 Gemini CLI 账号；隔离 custom_user_home 下仅读取显式偏好配置，不穿透扫描宿主 Antigravity
    if coord.custom_user_home.is_some() {
        if let Some((cid, csec)) = pref_agy_pair {
            if !list
                .iter()
                .any(|p| p.client_id == cid && p.client_secret == csec)
            {
                list.push(OAuthClientConfig {
                    client_id: cid,
                    client_secret: csec,
                    token_endpoint_override: None,
                    userinfo_endpoint_override: None,
                });
            }
        }
    } else if let Ok(agy_cands) = resolve_oauth_candidates(coord) {
        for cfg in agy_cands {
            if !list
                .iter()
                .any(|p| p.client_id == cfg.client_id && p.client_secret == cfg.client_secret)
            {
                list.push(cfg);
            }
        }
    }

    let mut used_mock_fallback = false;
    if let Ok(guard) = coord.oauth_endpoint_override.lock() {
        if let Some((ref tok_ep, ref ui_ep)) = *guard {
            if list.is_empty() {
                used_mock_fallback = true;
                list.push(OAuthClientConfig {
                    client_id: "test-client-id".to_string(),
                    client_secret: "test-client-secret".to_string(),
                    token_endpoint_override: None,
                    userinfo_endpoint_override: None,
                });
            }
            for c in &mut list {
                c.token_endpoint_override = Some(tok_ep.clone());
                c.userinfo_endpoint_override = Some(ui_ep.clone());
            }
        }
    }

    if list.is_empty() {
        return Err(first_err.unwrap_or_else(|| {
            OAuthError::ConfigMissing(
                "未检测到 Gemini CLI OAuth 客户端凭据：请先安装 @google/gemini-cli（自动识别），或在 ~/.agent-proxy-hub/gemini_cli_oauth_client.json / ~/.gemini/oauth_client.json / 环境变量 APH_GEMINI_CLI_OAUTH_CLIENT_ID & APH_GEMINI_CLI_OAUTH_CLIENT_SECRET 中配置。".to_string(),
            )
        }));
    }

    if let Some(pref_aud) = preferred_client_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let has_matching_client = list.iter().any(|c| c.client_id == pref_aud);
        if !has_matching_client && !used_mock_fallback {
            return Err(OAuthError::ConfigMissing(format!(
                "该账号令牌由客户端 {pref_aud} 签发，当前未检测到匹配的 Gemini CLI OAuth 客户端凭据：请先安装 @google/gemini-cli（自动识别），或在 ~/.agent-proxy-hub/gemini_cli_oauth_client.json / ~/.gemini/oauth_client.json 中配置对应凭据。"
            )));
        }
        if has_matching_client && !used_mock_fallback {
            // Google OAuth RT 严格绑定单一 client_id，匹配成功后剔除无关 client 避免吊销时跨客户端撞库
            list.retain(|c| c.client_id == pref_aud);
        }
    }

    prioritize_oauth_candidates_by_client_id(&mut list, preferred_client_id);
    Ok(list)
}

fn resolve_oauth_cfg(coord: &HubCoordinator) -> Result<OAuthClientConfig, OAuthError> {
    let list = resolve_oauth_candidates(coord)?;
    Ok(list.into_iter().next().unwrap())
}

fn cache_verified_oauth_pair_if_auto(coord: &HubCoordinator, cfg: &OAuthClientConfig) {
    if cfg.token_endpoint_override.is_some() {
        return;
    }
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let same_saved = d
        .preferences
        .agy_oauth_client_id
        .as_deref()
        .is_some_and(|s| s == cfg.client_id)
        && d.preferences
            .agy_oauth_client_secret
            .as_deref()
            .is_some_and(|s| s == cfg.client_secret);
    if !same_saved {
        d.preferences.agy_oauth_client_id = Some(cfg.client_id.clone());
        d.preferences.agy_oauth_client_secret = Some(cfg.client_secret.clone());
        d.preferences.has_agy_oauth_client_secret = true;
        let _ = coord.store.save(&d);
    }
}

pub(crate) async fn refresh_token_auto_match(
    coord: &HubCoordinator,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    candidates: &[OAuthClientConfig],
    rt: &str,
) -> Result<(OAuthTokenResponse, OAuthClientConfig), OAuthError> {
    refresh_token_auto_match_with_cache(coord, relay, landing, iso, candidates, rt, true).await
}

pub(crate) async fn refresh_token_auto_match_with_cache(
    coord: &HubCoordinator,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    candidates: &[OAuthClientConfig],
    rt: &str,
    cache_for_agy: bool,
) -> Result<(OAuthTokenResponse, OAuthClientConfig), OAuthError> {
    let mut last_err = OAuthError::ConfigMissing("未找到可用 OAuth 客户端配置".to_string());
    let mut revoked_err: Option<OAuthError> = None;
    for cfg in candidates {
        match refresh_google_access_token(&coord.connector, relay, landing, iso, cfg, rt).await {
            Ok(tok) => {
                if cache_for_agy {
                    cache_verified_oauth_pair_if_auto(coord, cfg);
                }
                return Ok((tok, cfg.clone()));
            }
            Err(OAuthError::InvalidClient(msg)) => {
                last_err = OAuthError::InvalidClient(msg);
                continue;
            }
            Err(OAuthError::Revoked(msg)) if candidates.len() > 1 => {
                // 多候选客户端时，用 Client A 刷新 Client B 签发的 RT 也可能返回 invalid_grant，继续尝试其余候选
                if revoked_err.is_none() {
                    revoked_err = Some(OAuthError::Revoked(msg));
                }
                continue;
            }
            Err(other) => return Err(other),
        }
    }
    Err(revoked_err.unwrap_or(last_err))
}

pub(crate) async fn exchange_code_auto_match(
    coord: &HubCoordinator,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    candidates: &[OAuthClientConfig],
    code: &str,
    redirect_uri: &str,
) -> Result<(OAuthTokenResponse, OAuthClientConfig), OAuthError> {
    exchange_code_auto_match_with_cache(coord, relay, landing, iso, candidates, code, redirect_uri, true)
        .await
}

pub(crate) async fn exchange_code_auto_match_with_cache(
    coord: &HubCoordinator,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    candidates: &[OAuthClientConfig],
    code: &str,
    redirect_uri: &str,
    cache_for_agy: bool,
) -> Result<(OAuthTokenResponse, OAuthClientConfig), OAuthError> {
    let mut last_err = OAuthError::ConfigMissing("未找到可用 OAuth 客户端配置".to_string());
    for cfg in candidates {
        match exchange_google_auth_code(&coord.connector, relay, landing, iso, cfg, code, redirect_uri).await {
            Ok(tok) => {
                if cache_for_agy {
                    cache_verified_oauth_pair_if_auto(coord, cfg);
                }
                return Ok((tok, cfg.clone()));
            }
            Err(OAuthError::InvalidClient(msg)) => {
                last_err = OAuthError::InvalidClient(msg);
                continue;
            }
            Err(other) => return Err(other),
        }
    }
    Err(last_err)
}

/// 判断账号是否处于待验证/地区受限态
pub(crate) fn is_verify_pending_status(status: &str) -> bool {
    status.eq_ignore_ascii_case("verify_required") || status.eq_ignore_ascii_case("region_blocked")
}

/// 经由目标账号专属出口精细探测 Google Cloud Code 状态（支持测试期 Mock 端点覆写）
pub(crate) async fn probe_agy_cloudcode_outcome(
    coord: &HubCoordinator,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    access_token: Option<&str>,
) -> AgyCloudCodeProbeOutcome {
    let Some(tok) = access_token.map(str::trim).filter(|s| !s.is_empty()) else {
        return AgyCloudCodeProbeOutcome::Unavailable("缺少 Access Token".to_string());
    };
    let custom_cc_ep = coord
        .cloudcode_endpoint_override
        .lock()
        .ok()
        .and_then(|g| g.clone());
    if let Some(ep) = custom_cc_ep {
        let eps = [ep.as_str()];
        return tokio::time::timeout(
            Duration::from_secs(12),
            probe_antigravity_cloudcode_state_with_endpoints(
                &coord.connector,
                relay,
                landing,
                iso,
                tok,
                &eps,
                true,
            ),
        )
        .await
        .unwrap_or_else(|_| AgyCloudCodeProbeOutcome::Unavailable("Cloud Code 探测超时".to_string()));
    }

    if coord
        .oauth_endpoint_override
        .lock()
        .ok()
        .is_some_and(|g| g.is_some())
    {
        return AgyCloudCodeProbeOutcome::Unavailable("OAuth Mock 模式跳过公网 Cloud Code 探测".to_string());
    }

    tokio::time::timeout(
        Duration::from_secs(28),
        probe_antigravity_cloudcode_state(&coord.connector, relay, landing, iso, tok),
    )
    .await
    .unwrap_or_else(|_| AgyCloudCodeProbeOutcome::Unavailable("Cloud Code 探测超时".to_string()))
}

/// 解析目标账号或 agy 席位使用的 (landing_node, relay_node, isolation)（向后兼容配额快照包装）
pub(crate) async fn best_effort_fetch_agy_quota(
    coord: &HubCoordinator,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    access_token: Option<&str>,
) -> Option<aph_core::AccountQuotaSnapshot> {
    match probe_agy_cloudcode_outcome(coord, relay, landing, iso, access_token).await {
        AgyCloudCodeProbeOutcome::Healthy { snapshot, .. } => Some(snapshot),
        _ => None,
    }
}

/// 将 Cloud Code 精细探测结果原子写回 ManagedAccount，返回是否处于健康态（true = Healthy）
/// - Healthy：写回套餐/配额、恢复 status="valid"、清空 last_error 及 provider_meta 中的 verify_url / verify_reason
/// - VerifyRequired / RegionBlocked / Banned：精准落盘状态与官方验证链接
/// - Unavailable：若 `default_valid_on_unavailable` 为真且当前并非待验证/受限态，置回 "valid"；否则保留原状态不抖动
pub(crate) fn apply_cloudcode_probe_to_account(
    acct: &mut ManagedAccount,
    outcome: AgyCloudCodeProbeOutcome,
    default_valid_on_unavailable: bool,
) -> bool {
    let prev_status = acct.status.clone();
    match outcome {
        AgyCloudCodeProbeOutcome::Healthy {
            snapshot,
            auto_onboarded,
        } => {
            if snapshot.plan_tier.is_some() {
                acct.plan_tier = snapshot.plan_tier.clone();
            }
            // 双重反降级守卫：
            // 1) 若本次仅 loadCodeAssist 成功但配额接口瞬时返回空桶，且账号已有非空旧配额缓存，绝不擦空；
            // 2) 若账号已有含 7d 周配额的完整 cloudcode_summary，而本次降级返回了无周配额的残缺 cloudcode_models（仅 2 个 5h 槽位），
            //    绝不允许残缺快照覆盖掉完整 4 槽位与原 fetched_at，仅同步补齐套餐标签。
            let existing_has_summary_weekly = acct.quota.as_ref().is_some_and(|q| {
                q.source == "cloudcode_summary"
                    && q.buckets
                        .iter()
                        .any(|b| b.period.as_deref() == Some("weekly") || b.key.ends_with(":weekly"))
            });
            let incoming_has_weekly = snapshot
                .buckets
                .iter()
                .any(|b| b.period.as_deref() == Some("weekly") || b.key.ends_with(":weekly"));
            let is_degraded_models_downgrade = existing_has_summary_weekly
                && snapshot.source == "cloudcode_models"
                && !incoming_has_weekly;

            if (snapshot.buckets.is_empty()
                && acct.quota.as_ref().is_some_and(|q| !q.buckets.is_empty()))
                || is_degraded_models_downgrade
            {
                if let Some(ref mut existing) = acct.quota {
                    if snapshot.plan_tier.is_some() {
                        existing.plan_tier = snapshot.plan_tier.clone();
                    }
                    if snapshot.plan_label.is_some() {
                        existing.plan_label = snapshot.plan_label.clone();
                    }
                }
            } else {
                acct.quota = Some(snapshot);
            }
            acct.status = "valid".to_string();
            acct.last_error = None;
            acct.provider_meta.remove("verify_url");
            acct.provider_meta.remove("verify_reason");
            if auto_onboarded {
                HubEventLogger::default_logger().info(
                    "ACCOUNT",
                    format!("已为 Antigravity 新账号 ({}) 静默完成 Google Cloud Code 开通并同步配额", acct.email),
                );
            }
            true
        }
        AgyCloudCodeProbeOutcome::VerifyRequired {
            reason_code,
            message,
            validation_url,
        } => {
            let safe_msg = HubEventLogger::redact_secrets(&message);
            acct.status = "verify_required".to_string();
            acct.last_error = Some(safe_msg.clone());
            acct.provider_meta
                .insert("verify_url".to_string(), validation_url);
            acct.provider_meta
                .insert("verify_reason".to_string(), reason_code);
            if !prev_status.eq_ignore_ascii_case("verify_required") {
                HubEventLogger::default_logger().warn(
                    "ACCOUNT",
                    format!("检测到 Antigravity 账号 ({}) 需完成 Google 安全验证：{safe_msg}", acct.email),
                );
            }
            false
        }
        AgyCloudCodeProbeOutcome::RegionBlocked {
            reason_code,
            message,
        } => {
            let safe_msg = HubEventLogger::redact_secrets(&message);
            acct.status = "region_blocked".to_string();
            acct.last_error = Some(safe_msg.clone());
            acct.provider_meta.remove("verify_url");
            acct.provider_meta
                .insert("verify_reason".to_string(), reason_code);
            if !prev_status.eq_ignore_ascii_case("region_blocked") {
                HubEventLogger::default_logger().warn(
                    "ACCOUNT",
                    format!("检测到 Antigravity 账号 ({}) 当前出口节点地区受限：{safe_msg}", acct.email),
                );
            }
            false
        }
        AgyCloudCodeProbeOutcome::Banned { message } => {
            let safe_msg = HubEventLogger::redact_secrets(&message);
            acct.status = "banned".to_string();
            acct.last_error = Some(safe_msg.clone());
            acct.provider_meta.remove("verify_url");
            acct.provider_meta
                .insert("verify_reason".to_string(), "ACCOUNT_DISABLED".to_string());
            if !prev_status.eq_ignore_ascii_case("banned") {
                HubEventLogger::default_logger().warn(
                    "ACCOUNT",
                    format!("检测到 Antigravity 账号 ({}) 已被停用或封禁：{safe_msg}", acct.email),
                );
            }
            false
        }
        AgyCloudCodeProbeOutcome::Unavailable(_) => {
            if default_valid_on_unavailable
                && !is_verify_pending_status(&acct.status)
                && !acct.status.eq_ignore_ascii_case("banned")
            {
                acct.status = "valid".to_string();
                acct.last_error = None;
            }
            false
        }
    }
}

fn is_deterministic_cloudcode_block(outcome: &AgyCloudCodeProbeOutcome) -> bool {
    matches!(
        outcome,
        AgyCloudCodeProbeOutcome::VerifyRequired { .. }
            | AgyCloudCodeProbeOutcome::RegionBlocked { .. }
            | AgyCloudCodeProbeOutcome::Banned { .. }
    )
}

pub(crate) fn resolve_route_for_seat(
    coord: &HubCoordinator,
    seat_id: &str,
    preferred_node_id: Option<&str>,
) -> Result<(ProxyNode, Option<ProxyNode>, IsolationSettings), String> {
    let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let target_seat = d
        .seats
        .iter()
        .find(|s| s.id.eq_ignore_ascii_case(seat_id));

    let explicit_pref = preferred_node_id
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let seat_bound_id = target_seat
        .and_then(|s| s.bound_node_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let chosen_id = explicit_pref.or(seat_bound_id);

    let landing = chosen_id
        .and_then(|id| d.nodes.iter().find(|n| n.id == id))
        .or_else(|| d.nodes.first())
        .cloned()
        .ok_or_else(|| "当前线路池没有任何可用节点，请先添加出口线路".to_string())?;

    // 仅当账号跟随席位默认线路、或账号专属节点恰好等于席位当前主线时，才继承席位的前置中转；
    // 且必须同时满足中转节点已启用、与落地节点协议兼容，避免把席位中转误拼到账号独立直连专线上。
    let should_inherit_seat_relay = explicit_pref.is_none() || explicit_pref == seat_bound_id;
    let relay = if should_inherit_seat_relay {
        target_seat
            .and_then(|s| s.relay_node_id.as_deref())
            .map(str::trim)
            .filter(|rid| !rid.is_empty() && *rid != landing.id)
            .and_then(|rid| d.nodes.iter().find(|n| n.id == rid && n.enabled))
            .filter(|rn| ProxyNode::validate_chain_pair(rn, &landing).is_ok())
            .cloned()
    } else {
        None
    };

    Ok((landing, relay, d.isolation.clone()))
}

/// 当账号跟随席位默认线路（未显式绑定专属节点）且席位当前节点离线/禁用且无有效中转时，
/// 按「席位备用节点 -> 同组在线节点 -> 池中低延迟在线代理节点」顺序自动择优容灾（尊重国家门禁）。
pub(crate) fn select_healthy_fallback_node_for_seat(
    d: &aph_core::HubStateDocument,
    seat: Option<&aph_core::AppSeat>,
    current_landing: &aph_core::ProxyNode,
) -> Option<aph_core::ProxyNode> {
    let expected_cc = seat
        .and_then(|s| s.expected_country_code.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let is_candidate = |n: &aph_core::ProxyNode| -> bool {
        if n.id == current_landing.id
            || !n.enabled
            || n.is_info_entry()
            || n.protocol == aph_core::ProxyProtocol::DIRECT_PHYSICAL
            || !n.status.eq_ignore_ascii_case("online")
        {
            return false;
        }
        if let Some(cc) = expected_cc {
            if !aph_net::node_matches_expected_country(n, cc) {
                return false;
            }
        }
        true
    };

    // 1. 优先席位显式配置的备用节点
    if let Some(fb_id) = seat
        .and_then(|s| s.fallback_node_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(n) = d.nodes.iter().find(|n| n.id == fb_id && is_candidate(n)) {
            return Some(n.clone());
        }
    }

    // 2. 其次优先同分组内延迟最低的在线节点
    let cur_group = current_landing.group.trim();
    if !cur_group.is_empty() {
        let mut same_group: Vec<&aph_core::ProxyNode> = d
            .nodes
            .iter()
            .filter(|n| is_candidate(n) && n.group.trim().eq_ignore_ascii_case(cur_group))
            .collect();
        same_group.sort_by_key(|n| n.latency_ms.unwrap_or(i32::MAX));
        if let Some(best) = same_group.first() {
            return Some((*best).clone());
        }
    }

    // 3. 兜底挑选池中任意在线、非直出、延迟最低的健康代理节点
    let mut others: Vec<&aph_core::ProxyNode> = d.nodes.iter().filter(|n| is_candidate(n)).collect();
    others.sort_by_key(|n| n.latency_ms.unwrap_or(i32::MAX));
    others.first().map(|n| (*n).clone())
}

fn resolve_account_route(
    coord: &HubCoordinator,
    preferred_node_id: Option<&str>,
) -> Result<(ProxyNode, Option<ProxyNode>, IsolationSettings), String> {
    resolve_route_for_seat(coord, "agy", preferred_node_id)
}

fn is_placeholder_platform_email(email: &str) -> bool {
    let trimmed = email.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.ends_with(".local") {
        return true;
    }
    if let Some((local_part, _)) = trimmed.split_once('@') {
        if local_part.ends_with("-local")
            || local_part.starts_with("local-")
            || local_part.starts_with("backup-")
        {
            return true;
        }
    }
    false
}

fn is_placeholder_agy_email(email: &str) -> bool {
    is_placeholder_platform_email(email)
}

fn merge_extra_secrets_json(existing: Option<&str>, incoming: Option<&str>) -> Option<String> {
    match (existing, incoming) {
        (None, None) => None,
        (Some(e), None) => Some(e.to_string()),
        (None, Some(i)) => Some(i.to_string()),
        (Some(e), Some(i)) => {
            if let (Ok(mut e_map), Ok(i_map)) = (
                serde_json::from_str::<serde_json::Map<String, Value>>(e),
                serde_json::from_str::<serde_json::Map<String, Value>>(i),
            ) {
                for (k, v) in i_map {
                    if !v.as_str().is_some_and(|s| s.trim().is_empty()) {
                        e_map.insert(k, v);
                    }
                }
                serde_json::to_string(&e_map).ok().or_else(|| Some(i.to_string()))
            } else {
                Some(i.to_string())
            }
        }
    }
}

fn userinfo_only_oauth_cfg(coord: &HubCoordinator) -> OAuthClientConfig {
    let override_ep = coord
        .oauth_endpoint_override
        .lock()
        .ok()
        .and_then(|g| g.clone());
    OAuthClientConfig {
        client_id: String::new(),
        client_secret: String::new(),
        token_endpoint_override: override_ep.as_ref().map(|(t, _)| t.clone()),
        userinfo_endpoint_override: override_ep.map(|(_, u)| u),
    }
}

pub(crate) fn upsert_account_locked(
    accounts: &mut Vec<ManagedAccount>,
    incoming: ManagedAccount,
) -> ManagedAccount {
    let incoming_plat = aph_apps::normalize_platform_id(&incoming.platform)
        .unwrap_or(incoming.platform.as_str());
    let incoming_api_key = incoming.api_key_secret();
    let incoming_is_placeholder = is_placeholder_platform_email(&incoming.email);
    let existing_idx = accounts.iter().position(|a| {
        let a_plat = aph_apps::normalize_platform_id(&a.platform).unwrap_or(a.platform.as_str());
        if !a_plat.eq_ignore_ascii_case(incoming_plat) {
            return false;
        }
        if incoming.auth_mode.eq_ignore_ascii_case("api_key")
            || a.auth_mode.eq_ignore_ascii_case("api_key")
        {
            if !(incoming.auth_mode.eq_ignore_ascii_case("api_key")
                && a.auth_mode.eq_ignore_ascii_case("api_key"))
            {
                return false;
            }
            if let (Some(k1), Some(k2)) = (&incoming_api_key, a.api_key_secret()) {
                fn norm_opt(s: Option<&str>) -> &str {
                    s.map(str::trim).unwrap_or("")
                }
                return k1 == &k2
                    && norm_opt(incoming.provider_meta.get("api_base_url").map(String::as_str))
                        .eq_ignore_ascii_case(norm_opt(
                            a.provider_meta.get("api_base_url").map(String::as_str),
                        ))
                    && norm_opt(incoming.provider_meta.get("model_override").map(String::as_str))
                        .eq_ignore_ascii_case(norm_opt(
                            a.provider_meta.get("model_override").map(String::as_str),
                        ))
                    && norm_opt(incoming.label.as_deref())
                        .eq_ignore_ascii_case(norm_opt(a.label.as_deref()));
            }
            return false;
        }
        // 多区服 / 多工作区平台隔离维度校验
        if matches!(incoming_plat, "trae" | "codebuddy") {
            let r1 = incoming
                .provider_meta
                .get("region_edition")
                .map(String::as_str)
                .unwrap_or("intl");
            let r2 = a
                .provider_meta
                .get("region_edition")
                .map(String::as_str)
                .unwrap_or("intl");
            if !r1.eq_ignore_ascii_case(r2) {
                return false;
            }
        }
        if incoming_plat == "codex" {
            if let (Some(w1), Some(w2)) = (
                incoming
                    .provider_meta
                    .get("chatgpt_account_id")
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty()),
                a.provider_meta
                    .get("chatgpt_account_id")
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty()),
            ) {
                if !w1.eq_ignore_ascii_case(w2) {
                    return false;
                }
            }
        }
        if incoming_plat == "kiro" {
            for dim in ["start_url", "idc_region"] {
                if let (Some(v1), Some(v2)) = (
                    incoming
                        .provider_meta
                        .get(dim)
                        .map(String::as_str)
                        .filter(|s| !s.trim().is_empty()),
                    a.provider_meta
                        .get(dim)
                        .map(String::as_str)
                        .filter(|s| !s.trim().is_empty()),
                ) {
                    if !v1.eq_ignore_ascii_case(v2) {
                        return false;
                    }
                }
            }
        }
        if !incoming_is_placeholder
            && !is_placeholder_platform_email(&a.email)
            && a.email.eq_ignore_ascii_case(&incoming.email)
        {
            return true;
        }
        if incoming
            .refresh_token
            .as_deref()
            .filter(|s| !s.is_empty())
            .zip(a.refresh_token.as_deref().filter(|s| !s.is_empty()))
            .is_some_and(|(r1, r2)| r1 == r2)
        {
            return true;
        }
        incoming_is_placeholder
            && incoming
                .access_token
                .as_deref()
                .filter(|s| !s.is_empty())
                .zip(a.access_token.as_deref().filter(|s| !s.is_empty()))
                .is_some_and(|(t1, t2)| t1 == t2)
    });

    if let Some(idx) = existing_idx {
        let a = &mut accounts[idx];
        if !incoming.email.trim().is_empty()
            && (!is_placeholder_platform_email(&incoming.email)
                || is_placeholder_platform_email(&a.email))
        {
            a.email = incoming.email;
        }
        if incoming.display_name.is_some() {
            a.display_name = incoming.display_name;
        }
        if incoming
            .label
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            a.label = incoming.label;
        }
        if !incoming.auth_mode.trim().is_empty() {
            a.auth_mode = incoming.auth_mode;
        }
        for (k, v) in incoming.provider_meta {
            if !v.trim().is_empty() {
                a.provider_meta.insert(k, v);
            }
        }
        if incoming.extra_secrets.is_some() {
            a.extra_secrets = merge_extra_secrets_json(
                a.extra_secrets.as_deref(),
                incoming.extra_secrets.as_deref(),
            );
        }
        // RT 防旧回写覆盖（按 expiresAt 对比，覆盖所有 RT 轮换型平台：Claude / Codex / Kiro / CodeBuddy）
        // 当捕获/离线导入的 Token 比保险库里已有 Token 更旧时，保留保险库中较新的 Token 与过期时间
        let protect_fresher_rotating_token = matches!(
            incoming_plat,
            "claude" | "codex" | "kiro" | "codebuddy"
        ) && (incoming.source.eq_ignore_ascii_case("local")
            || (incoming.source.eq_ignore_ascii_case("rt") && incoming.quota.is_none()))
            && a.access_token.as_deref().is_some_and(|s| !s.trim().is_empty())
            && a.refresh_token.as_deref().is_some_and(|s| !s.trim().is_empty())
            && a.expiry_timestamp > incoming.expiry_timestamp + 60;

        if !protect_fresher_rotating_token {
            if incoming.refresh_token.is_some() {
                a.refresh_token = incoming.refresh_token;
            }
            if incoming.access_token.is_some() {
                a.access_token = incoming.access_token;
            }
            if incoming.id_token.is_some() {
                a.id_token = incoming.id_token;
            }
            if incoming.expiry_timestamp > 0 {
                a.expiry_timestamp = incoming.expiry_timestamp;
            }
        }
        if incoming
            .plan_tier
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            a.plan_tier = incoming.plan_tier;
        }
        if incoming
            .membership_expires_at
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            a.membership_expires_at = incoming.membership_expires_at;
            a.provider_meta.remove("membership_expires_suppressed");
        }
        let incoming_verified_quota = incoming.quota.is_some();
        if incoming.quota.is_some() {
            a.quota = incoming.quota;
        }
        // 关键保护：重新导入 RT 或重新 OAuth 时保留已有密码/辅邮/2FA/绑定节点，仅在新值非空时覆盖
        if incoming
            .account_password
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        {
            a.account_password = incoming.account_password;
        }
        if incoming
            .recovery_email
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            a.recovery_email = incoming.recovery_email;
        }
        if incoming
            .totp_secret
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            a.totp_secret = incoming.totp_secret;
        }
        if incoming
            .bound_node_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            a.bound_node_id = incoming.bound_node_id;
        }
        if !incoming.source.trim().is_empty() {
            a.source = incoming.source;
        }
        // 封禁保护：已被远端确认 banned 的账号，除非新入库记录附带远端配额核验成功，否则不得洗白为 valid
        let preserve_banned = a.status.eq_ignore_ascii_case("banned")
            && !incoming.status.eq_ignore_ascii_case("banned")
            && !incoming.status.eq_ignore_ascii_case("revoked")
            && !incoming_verified_quota;
        if !preserve_banned {
            let next_status = incoming.status.clone();
            a.status = incoming.status;
            a.last_error = incoming
                .last_error
                .map(|m| HubEventLogger::redact_secrets(&m));
            if next_status.eq_ignore_ascii_case("valid") {
                a.provider_meta.remove("verify_url");
                a.provider_meta.remove("verify_reason");
            }
        }
        a.last_refreshed_at = incoming.last_refreshed_at.or(a.last_refreshed_at);
        a.clone()
    } else {
        let mut clean_incoming = incoming;
        clean_incoming.last_error = clean_incoming
            .last_error
            .map(|m| HubEventLogger::redact_secrets(&m));
        accounts.push(clean_incoming.clone());
        clean_incoming
    }
}

fn is_auto_backup_label(label: Option<&str>) -> bool {
    let Some(s) = label.map(str::trim) else {
        return false;
    };
    matches!(s, "切号前自动备份原号" | "本机捕获账号")
}

/// 判断两条非 API Key 账号记录是否属于同一平台下的同一逻辑账号（遵守多区服 / 多工作区隔离维度）
fn accounts_represent_same_identity(a: &ManagedAccount, b: &ManagedAccount) -> bool {
    if a.auth_mode.eq_ignore_ascii_case("api_key") || b.auth_mode.eq_ignore_ascii_case("api_key") {
        return false;
    }
    let pa = aph_apps::normalize_platform_id(&a.platform).unwrap_or(a.platform.as_str());
    let pb = aph_apps::normalize_platform_id(&b.platform).unwrap_or(b.platform.as_str());
    if !pa.eq_ignore_ascii_case(pb) {
        return false;
    }
    if matches!(pa, "trae" | "codebuddy") {
        let r1 = a
            .provider_meta
            .get("region_edition")
            .map(String::as_str)
            .unwrap_or("intl");
        let r2 = b
            .provider_meta
            .get("region_edition")
            .map(String::as_str)
            .unwrap_or("intl");
        if !r1.eq_ignore_ascii_case(r2) {
            return false;
        }
    }
    if pa == "codex" {
        if let (Some(w1), Some(w2)) = (
            a.provider_meta
                .get("chatgpt_account_id")
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty()),
            b.provider_meta
                .get("chatgpt_account_id")
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty()),
        ) {
            if !w1.eq_ignore_ascii_case(w2) {
                return false;
            }
        }
    }
    if pa == "kiro" {
        for dim in ["start_url", "idc_region"] {
            if let (Some(v1), Some(v2)) = (
                a.provider_meta
                    .get(dim)
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty()),
                b.provider_meta
                    .get(dim)
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty()),
            ) {
                if !v1.eq_ignore_ascii_case(v2) {
                    return false;
                }
            }
        }
    }
    if !is_placeholder_platform_email(&a.email)
        && !is_placeholder_platform_email(&b.email)
        && a.email.eq_ignore_ascii_case(&b.email)
    {
        return true;
    }
    a.refresh_token
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .zip(b.refresh_token.as_deref().filter(|s| !s.trim().is_empty()))
        .is_some_and(|(r1, r2)| r1 == r2)
}

fn account_merge_priority(a: &ManagedAccount) -> (u8, u8, u8, u8, u8, u8, u8, i64, i64) {
    let status_rank = if a.status.eq_ignore_ascii_case("valid") {
        2
    } else if a.status.eq_ignore_ascii_case("revoked") || a.status.eq_ignore_ascii_case("banned") {
        0
    } else {
        1
    };
    let source_rank = if a.label.as_deref().map(str::trim) == Some("切号前自动备份原号") {
        0
    } else if a.source.eq_ignore_ascii_case("local") {
        1
    } else {
        2
    };
    let real_email_rank = u8::from(!is_placeholder_platform_email(&a.email));
    let healthy_err_rank = u8::from(a.last_error.as_deref().is_none_or(|s| s.trim().is_empty()));
    let quota_rank = u8::from(a.quota.is_some());
    let node_rank = u8::from(a.bound_node_id.as_deref().is_some_and(|s| !s.trim().is_empty()));
    let vault_rank = u8::from(
        a.account_password.as_deref().is_some_and(|s| !s.is_empty())
            || a.totp_secret.as_deref().is_some_and(|s| !s.trim().is_empty())
            || a.recovery_email.as_deref().is_some_and(|s| !s.trim().is_empty()),
    );
    let refreshed_ts = a
        .last_refreshed_at
        .map(|dt| dt.timestamp())
        .unwrap_or(0);
    (
        status_rank,
        source_rank,
        real_email_rank,
        healthy_err_rank,
        quota_rank,
        node_rank,
        vault_rank,
        refreshed_ts,
        a.expiry_timestamp,
    )
}

fn merge_duplicate_account_into_winner(winner: &mut ManagedAccount, loser: ManagedAccount) {
    if is_placeholder_platform_email(&winner.email) && !is_placeholder_platform_email(&loser.email) {
        winner.email = loser.email;
    }
    if winner.display_name.as_deref().is_none_or(|s| s.trim().is_empty()) {
        winner.display_name = loser.display_name;
    }
    if (winner.label.as_deref().is_none_or(|s| s.trim().is_empty())
        || is_auto_backup_label(winner.label.as_deref()))
        && loser.label.as_deref().is_some_and(|s| !s.trim().is_empty())
        && !is_auto_backup_label(loser.label.as_deref())
    {
        winner.label = loser.label;
    }
    if winner.bound_node_id.as_deref().is_none_or(|s| s.trim().is_empty()) {
        winner.bound_node_id = loser.bound_node_id;
    }
    if winner.quota.is_none() && loser.quota.is_some() {
        winner.quota = loser.quota;
    }
    if winner.plan_tier.as_deref().is_none_or(|s| s.trim().is_empty()) {
        winner.plan_tier = loser.plan_tier;
    }
    if winner
        .membership_expires_at
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        winner.membership_expires_at = loser.membership_expires_at;
    }
    if winner.id_token.as_deref().is_none_or(|s| s.trim().is_empty()) {
        winner.id_token = loser.id_token;
    }
    if winner.account_password.as_deref().is_none_or(|s| s.is_empty()) {
        winner.account_password = loser.account_password;
    }
    if winner.recovery_email.as_deref().is_none_or(|s| s.trim().is_empty()) {
        winner.recovery_email = loser.recovery_email;
    }
    if winner.totp_secret.as_deref().is_none_or(|s| s.trim().is_empty()) {
        winner.totp_secret = loser.totp_secret;
    }
    for (k, v) in loser.provider_meta {
        if !v.trim().is_empty() {
            winner.provider_meta.entry(k).or_insert(v);
        }
    }
    winner.extra_secrets = merge_extra_secrets_json(
        loser.extra_secrets.as_deref(),
        winner.extra_secrets.as_deref(),
    );
    let winner_missing_rt = winner
        .refresh_token
        .as_deref()
        .is_none_or(|s| s.trim().is_empty());
    let winner_revoked_loser_valid = winner.status.eq_ignore_ascii_case("revoked")
        && loser.status.eq_ignore_ascii_case("valid");
    if (winner_missing_rt || winner_revoked_loser_valid)
        && loser.refresh_token.as_deref().is_some_and(|s| !s.trim().is_empty())
    {
        winner.refresh_token = loser.refresh_token;
        if loser.access_token.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            winner.access_token = loser.access_token;
            winner.expiry_timestamp = loser.expiry_timestamp;
        }
        if winner_revoked_loser_valid {
            winner.status = "valid".to_string();
            winner.last_error = loser.last_error;
        }
    } else if winner
        .access_token
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
        && loser.access_token.as_deref().is_some_and(|s| !s.trim().is_empty())
    {
        winner.access_token = loser.access_token;
        winner.expiry_timestamp = loser.expiry_timestamp;
    }
    if winner.last_refreshed_at.is_none() {
        winner.last_refreshed_at = loser.last_refreshed_at;
    }
    if winner.last_switched_at.is_none() {
        winner.last_switched_at = loser.last_switched_at;
    }
}

/// 从同平台候选账号中按优先级选出唯一一个「当前使用中」账号 ID：
/// 1) 精确匹配 Refresh Token；2) 精确匹配 API Key；3) 匹配真实邮箱（优先健康主号而非自动备份副本）。
pub(crate) fn select_unique_active_account_id<'a, I>(
    candidates: I,
    active_email_hint: Option<&str>,
    active_rt_hint: Option<&str>,
    active_api_key_hint: Option<&str>,
) -> Option<String>
where
    I: IntoIterator<Item = &'a ManagedAccount>,
{
    let list: Vec<&ManagedAccount> = candidates.into_iter().collect();
    if let Some(rt) = active_rt_hint.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(best) = list
            .iter()
            .copied()
            .filter(|a| a.refresh_token.as_deref().map(str::trim) == Some(rt))
            .max_by_key(|a| account_merge_priority(a))
        {
            return Some(best.id.clone());
        }
    }
    if let Some(ak) = active_api_key_hint.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(best) = list
            .iter()
            .copied()
            .filter(|a| a.api_key_secret().as_deref().map(str::trim) == Some(ak))
            .max_by_key(|a| account_merge_priority(a))
        {
            return Some(best.id.clone());
        }
    }
    if let Some(em) = active_email_hint
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_placeholder_platform_email(s))
    {
        if let Some(best) = list
            .iter()
            .copied()
            .filter(|a| {
                !a.auth_mode.eq_ignore_ascii_case("api_key")
                    && !a.email.trim().is_empty()
                    && a.email.eq_ignore_ascii_case(em)
            })
            .max_by_key(|a| account_merge_priority(a))
        {
            return Some(best.id.clone());
        }
    }
    None
}

/// 合并同一平台下的重复分裂账号（保留最健康的主号，并从副本补全缺失的节点/配额/凭据信息）
pub(crate) fn deduplicate_accounts_locked(accounts: &mut Vec<ManagedAccount>) -> usize {
    let mut merged_count = 0usize;
    let mut i = 0usize;
    while i < accounts.len() {
        let mut j = i + 1;
        while j < accounts.len() {
            if accounts_represent_same_identity(&accounts[i], &accounts[j]) {
                let loser = if account_merge_priority(&accounts[j]) > account_merge_priority(&accounts[i]) {
                    let prev_i = accounts.remove(i);
                    // 移除 i 后原 j 挪到了 j - 1，将其移回 i 保持主号顺序稳定
                    let winner_j = accounts.remove(j - 1);
                    accounts.insert(i, winner_j);
                    prev_i
                } else {
                    accounts.remove(j)
                };
                merge_duplicate_account_into_winner(&mut accounts[i], loser);
                merged_count += 1;
                // 不递增 j，继续检查新的 accounts[j]
            } else {
                j += 1;
            }
        }
        i += 1;
    }
    merged_count
}

// ==================== 1. 列出账号池 ====================

pub async fn api_list_agy_accounts(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let (summary, has_saved, custom_exe) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let saved = d
            .preferences
            .agy_oauth_client_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            && d.preferences
                .agy_oauth_client_secret
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        let exe = d
            .seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case("agy"))
            .and_then(|s| s.custom_executable_path.clone());
        (coord.build_account_pool_summary(&d), saved, exe)
    };
    let discovered = discover_local_antigravity_oauth_candidates(custom_exe.as_deref());
    let oauth_configured = has_saved || discovered.is_some() || resolve_oauth_cfg(&coord).is_ok();
    let oauth_source_label = if has_saved {
        "已自动加密缓存本机/自定义授权配置".to_string()
    } else if let Some(ref d) = discovered {
        d.source_label.clone()
    } else {
        "未检测到本机 Antigravity 客户端".to_string()
    };
    ok_json(json!({
        "totalCount": summary.total_count,
        "activeAccountId": summary.active_account_id,
        "activeEmail": summary.active_email,
        "oauthConfigured": oauth_configured,
        "oauthSourceLabel": oauth_source_label,
        "accounts": summary.accounts,
    }))
}

// ==================== 2. 导入文本预览解析（零网络开销） ====================

pub async fn api_preview_agy_import(
    Json(req): Json<AccountImportPreviewRequest>,
) -> ApiResult {
    let raw_for_legacy = match crate::account_export_api::preprocess_import_payload(
        &req.raw_text,
        req.passphrase.as_deref(),
        "antigravity",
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

    let items = parse_account_import_batch(&raw_for_legacy);
    let valid_count = items.iter().filter(|i| i.valid).count();
    let credential_count = items
        .iter()
        .filter(|i| i.account_password.is_some() || i.totp_secret.is_some() || i.recovery_email.is_some())
        .count();
    // 预览只返回脱敏摘要与布尔字段标签，不回显明文密码/RT/2FA 密钥
    let preview: Vec<Value> = items
        .iter()
        .map(|i| {
            json!({
                "lineNumber": i.line_number,
                "email": i.email,
                "label": i.label,
                "valid": i.valid,
                "error": i.error,
                "hasRefreshToken": i.refresh_token.is_some(),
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

// ==================== 3. 批量/单条 RT 导入（附带密码/辅邮/2FA 自动托管） ====================

pub async fn api_import_agy_rt(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<AccountImportRtRequest>,
) -> ApiResult {
    let raw_for_legacy = match crate::account_export_api::preprocess_import_payload(
        &req.raw_text,
        req.passphrase.as_deref(),
        "antigravity",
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
                "antigravity",
                items,
                &req,
                source_kind,
            )
            .await;
        }
        crate::account_export_api::ImportPreprocessOutcome::StandardText(text) => text,
    };

    let parsed = parse_account_import_batch(&raw_for_legacy);
    if parsed.is_empty() {
        return err_json(StatusCode::BAD_REQUEST, "未检测到任何可导入内容");
    }

    let skip_verify = req.skip_verify.unwrap_or(false);
    let mut oauth_candidates = if skip_verify {
        None
    } else {
        match resolve_oauth_candidates(&coord) {
            Ok(c) => Some(c),
            Err(e) => {
                return err_json(StatusCode::PRECONDITION_REQUIRED, e.to_string());
            }
        }
    };

    let (landing, relay, iso) = match resolve_account_route(&coord, req.bound_node_id.as_deref()) {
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
                "message": item.error.unwrap_or_else(|| "缺少有效 Refresh Token".to_string()),
            }));
            continue;
        }
        let rt = item.refresh_token.unwrap_or_default();

        // 批量导入节流防 Google 并发风控（首条不等待）
        if idx > 0 && !skip_verify {
            tokio::time::sleep(Duration::from_millis(800)).await;
        }

        let (email, display_name, access_token, id_token, expiry_ts, status, last_error) =
            if let Some(ref mut candidates) = oauth_candidates {
                match refresh_token_auto_match(
                    &coord,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    candidates,
                    &rt,
                )
                .await
                {
                    Ok((tok, cfg)) => {
                        // 将验证通过的 OAuth 客户端置顶，后续批量条目一次命中无需重复试探
                        if let Some(pos) = candidates.iter().position(|c| {
                            c.client_id == cfg.client_id && c.client_secret == cfg.client_secret
                        }) {
                            if pos > 0 {
                                let matched = candidates.remove(pos);
                                candidates.insert(0, matched);
                            }
                        }
                        let exp = Utc::now().timestamp() + tok.expires_in;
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
                        let resolved_email = ui
                            .as_ref()
                            .map(|u| u.email.clone())
                            .or_else(|| jwt_hint.as_ref().map(|(e, _)| e.clone()))
                            .or_else(|| item.email.clone())
                            .unwrap_or_else(|| format!("agy-{}@unknown.local", new_short_hex(6)));
                        let resolved_name = ui
                            .and_then(|u| u.display_name)
                            .or_else(|| jwt_hint.and_then(|(_, n)| n));
                        (
                            resolved_email,
                            resolved_name,
                            Some(tok.access_token),
                            tok.id_token,
                            exp,
                            "valid".to_string(),
                            None,
                        )
                    }
                    Err(OAuthError::Revoked(msg)) => {
                        failed += 1;
                        results.push(json!({
                            "lineNumber": item.line_number,
                            "ok": false,
                            "email": item.email,
                            "message": msg,
                        }));
                        continue;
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
            } else {
                let fallback_email = item
                    .email
                    .clone()
                    .unwrap_or_else(|| format!("agy-{}@imported.local", new_short_hex(6)));
                (
                    fallback_email,
                    None,
                    None,
                    None,
                    0,
                    "unverified".to_string(),
                    None,
                )
            };

        let merged_label = match (item.label, label_prefix.as_ref()) {
            (Some(l), _) if !l.trim().is_empty() => Some(l),
            (_, Some(p)) => Some(p.clone()),
            _ => None,
        };

        let probe_outcome = probe_agy_cloudcode_outcome(
            &coord,
            relay.as_ref(),
            &landing,
            &iso,
            access_token.as_deref(),
        )
        .await;

        let mut acct = ManagedAccount {
            id: format!("acct_{}", new_short_hex(8)),
            platform: "antigravity".to_string(),
            auth_mode: "oauth".to_string(),
            email: email.clone(),
            display_name,
            label: merged_label,
            source: "rt".to_string(),
            plan_tier: None,
            membership_expires_at: None,
            quota: None,
            provider_meta: std::collections::BTreeMap::new(),
            refresh_token: Some(rt),
            access_token,
            id_token,
            expiry_timestamp: expiry_ts,
            extra_secrets: None,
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
            last_error,
            created_at: Local::now().fixed_offset(),
            last_refreshed_at: if !skip_verify {
                Some(Local::now().fixed_offset())
            } else {
                None
            },
            last_switched_at: None,
        };
        apply_cloudcode_probe_to_account(&mut acct, probe_outcome, false);

        let saved = {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            let s = upsert_account_locked(&mut d.accounts, acct);
            let _ = coord.store.save(&d);
            s
        };
        imported += 1;
        let import_note = if saved.status.eq_ignore_ascii_case("verify_required") {
            "已加密入库（检测到需完成 Google 安全验证）"
        } else if saved.status.eq_ignore_ascii_case("region_blocked") {
            "已加密入库（当前节点地区受限，请更换支持地区节点）"
        } else {
            "已加密入库"
        };
        results.push(json!({
            "lineNumber": item.line_number,
            "ok": true,
            "id": saved.id,
            "email": saved.email,
            "status": saved.status,
            "message": import_note,
        }));
    }

    coord.bump_revision();
    let first_err = results
        .iter()
        .find(|r| r.get("ok").and_then(Value::as_bool) == Some(false))
        .and_then(|r| r.get("message").and_then(Value::as_str))
        .map(str::to_string);
    if let Some(err_msg) = first_err {
        HubEventLogger::default_logger().warn(
            "ACCOUNT",
            format!(
                "Antigravity RT 导入完成：成功 {imported} 条，失败 {failed} 条（路由={} · 首个原因={}）",
                landing.name, err_msg
            ),
        );
    } else {
        HubEventLogger::default_logger().info(
            "ACCOUNT",
            format!("Antigravity RT 导入完成：成功 {imported} 条，失败 {failed} 条（路由={}）", landing.name),
        );
    }
    let summary = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        coord.build_account_pool_summary(&d)
    };
    ok_json(json!({
        "importedCount": imported,
        "failedCount": failed,
        "results": results,
        "accounts": summary.accounts,
    }))
}

// ==================== 4. 一键捕获本机当前激活账号 ====================

pub async fn api_import_local_agy_account(State(coord): State<Arc<HubCoordinator>>) -> ApiResult {
    let read_keyring = coord.custom_user_home.is_none();
    let bundle = match read_local_antigravity_credential(coord.custom_user_home.as_deref(), read_keyring) {
        Ok(Some(b)) => b,
        Ok(None) => {
            return err_json(
                StatusCode::NOT_FOUND,
                "未在本机检测到已登录的 Antigravity 凭据（Credential Manager / jetski-standalone-oauth-token）",
            )
        }
        Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e),
    };

    let (agy_node_id, existing_real_email, existing_display_name) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let nid = d
            .seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case("agy"))
            .and_then(|s| s.bound_node_id.clone());
        let matched = d.accounts.iter().find(|a| {
            a.platform.eq_ignore_ascii_case("antigravity")
                && a.refresh_token.as_deref() == Some(bundle.refresh_token.as_str())
        });
        let em = matched
            .map(|a| a.email.clone())
            .filter(|e| !is_placeholder_agy_email(e));
        let dn = matched.and_then(|a| a.display_name.clone());
        (nid, em, dn)
    };

    let jwt_hint = bundle
        .id_token
        .as_deref()
        .and_then(decode_jwt_email_unverified);

    let mut email = bundle
        .email
        .clone()
        .filter(|e| !is_placeholder_agy_email(e))
        .or_else(|| jwt_hint.as_ref().map(|(e, _)| e.clone()))
        .or(existing_real_email)
        .unwrap_or_default();
    let mut display_name = jwt_hint
        .and_then(|(_, n)| n)
        .or(existing_display_name);

    let mut access_token = bundle.access_token.clone();
    let mut id_token = bundle.id_token.clone();
    let mut expiry_timestamp = bundle.expiry_timestamp;
    let mut captured_probe_outcome: Option<AgyCloudCodeProbeOutcome> = None;

    if let Ok((landing, relay, iso)) = resolve_account_route(&coord, agy_node_id.as_deref()) {
        let userinfo_cfg = userinfo_only_oauth_cfg(&coord);
        let oauth_candidates = resolve_oauth_candidates(&coord).ok();
        let now_ts = Utc::now().timestamp();
        let mut refreshed_once = false;

        // 1. 本地 access_token 为空或已过期时，优先通过专属线路用 refresh_token 续期
        let needs_proactive_refresh = access_token.trim().is_empty()
            || (expiry_timestamp > 0 && expiry_timestamp <= now_ts + 120);
        if needs_proactive_refresh && !bundle.refresh_token.trim().is_empty() {
            if let Some(ref cands) = oauth_candidates {
                if let Ok((tok, _cfg)) = refresh_token_auto_match(
                    &coord,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    cands,
                    &bundle.refresh_token,
                )
                .await
                {
                    refreshed_once = true;
                    access_token = tok.access_token;
                    expiry_timestamp = Utc::now().timestamp() + tok.expires_in;
                    if tok.id_token.is_some() {
                        id_token = tok.id_token;
                        if let Some((e, n)) =
                            id_token.as_deref().and_then(decode_jwt_email_unverified)
                        {
                            if is_placeholder_agy_email(&email) {
                                email = e;
                            }
                            if display_name.is_none() {
                                display_name = n;
                            }
                        }
                    }
                }
            }
        }

        // 2. 拉取 Google userinfo（补齐真实邮箱与昵称）及官方 5h/7d 分组配额
        let mut userinfo_ok = !is_placeholder_agy_email(&email) && display_name.is_some();
        if !access_token.trim().is_empty() {
            if !userinfo_ok {
                if let Ok(u) = fetch_google_userinfo(
                    &coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &userinfo_cfg,
                    &access_token,
                )
                .await
                {
                    if !u.email.trim().is_empty() {
                        email = u.email;
                    }
                    if u.display_name.is_some() {
                        display_name = u.display_name;
                    }
                    userinfo_ok = true;
                }
            }
            let mut probe_outcome = probe_agy_cloudcode_outcome(
                &coord,
                relay.as_ref(),
                &landing,
                &iso,
                Some(&access_token),
            )
            .await;

            // 3. 若本地 access_token 实际已失效（例如被提前吊销/时间戳缺失）且未命中确定性 403 验证阻断，补做一次续期后重查 userinfo + 配额
            if (!userinfo_ok
                || matches!(probe_outcome, AgyCloudCodeProbeOutcome::Unavailable(_)))
                && !refreshed_once
                && !bundle.refresh_token.trim().is_empty()
            {
                if let Some(ref cands) = oauth_candidates {
                    if let Ok((tok, _cfg)) = refresh_token_auto_match(
                        &coord,
                        relay.as_ref(),
                        &landing,
                        &iso,
                        cands,
                        &bundle.refresh_token,
                    )
                    .await
                    {
                        access_token = tok.access_token;
                        expiry_timestamp = Utc::now().timestamp() + tok.expires_in;
                        if tok.id_token.is_some() {
                            id_token = tok.id_token;
                            if let Some((e, n)) =
                                id_token.as_deref().and_then(decode_jwt_email_unverified)
                            {
                                if is_placeholder_agy_email(&email) {
                                    email = e;
                                }
                                if display_name.is_none() {
                                    display_name = n;
                                }
                            }
                        }
                        if is_placeholder_agy_email(&email) || display_name.is_none() {
                            if let Ok(u) = fetch_google_userinfo(
                                &coord.connector,
                                relay.as_ref(),
                                &landing,
                                &iso,
                                &userinfo_cfg,
                                &access_token,
                            )
                            .await
                            {
                                if !u.email.trim().is_empty() {
                                    email = u.email;
                                }
                                if u.display_name.is_some() {
                                    display_name = u.display_name;
                                }
                            }
                        }
                        if matches!(probe_outcome, AgyCloudCodeProbeOutcome::Unavailable(_)) {
                            probe_outcome = probe_agy_cloudcode_outcome(
                                &coord,
                                relay.as_ref(),
                                &landing,
                                &iso,
                                Some(&access_token),
                            )
                            .await;
                        }
                    }
                }
            }
            captured_probe_outcome = Some(probe_outcome);
        }
    }

    if email.trim().is_empty() {
        email = format!("local-{}@antigravity.local", new_short_hex(6));
    }

    let mut incoming = ManagedAccount {
        id: format!("acct_{}", new_short_hex(8)),
        platform: "antigravity".to_string(),
        email: email.clone(),
        display_name,
        label: Some("本机捕获账号".to_string()),
        source: "local".to_string(),
        plan_tier: None,
        quota: None,
        refresh_token: Some(bundle.refresh_token),
        access_token: if access_token.trim().is_empty() {
            None
        } else {
            Some(access_token)
        },
        id_token,
        expiry_timestamp,
        bound_node_id: agy_node_id,
        status: "valid".to_string(),
        last_refreshed_at: Some(Local::now().fixed_offset()),
        ..ManagedAccount::default()
    };
    if let Some(outcome) = captured_probe_outcome {
        apply_cloudcode_probe_to_account(&mut incoming, outcome, false);
    }

    let (saved, summary) = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let s = upsert_account_locked(&mut d.accounts, incoming);
        let _ = coord.store.save(&d);
        let pool = coord.build_account_pool_summary(&d);
        (s, pool)
    };
    coord.invalidate_local_cred_cache();
    coord.bump_revision();
    HubEventLogger::default_logger().info(
        "ACCOUNT",
        format!("已捕获本机当前 Antigravity 账号 ({}) 并加密归档至账号池", saved.email),
    );
    ok_json(json!({
        "ok": true,
        "account": saved.to_public_dto(Some(&saved.email), saved.refresh_token.as_deref()),
        "accounts": summary.accounts,
    }))
}

// ==================== 5. 按需安全查询密码 / 辅邮 / 实时 2FA（POST + no-store + Sec-Fetch-Site） ====================

pub async fn api_query_agy_account_secrets(
    State(coord): State<Arc<HubCoordinator>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Some(sfs) = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
    {
        let norm = sfs.trim();
        if !norm.eq_ignore_ascii_case("same-origin") && !norm.eq_ignore_ascii_case("none") {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "message": "Forbidden: non-same-origin secret access denied" })),
            )
                .into_response();
        }
    }

    let acct_opt = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.accounts.iter().find(|a| a.id == id).cloned()
    };
    let Some(acct) = acct_opt else {
        return err_json(StatusCode::NOT_FOUND, "未找到指定账号").into_response();
    };

    let (totp_code, totp_remaining_sec, totp_error) = match acct.totp_secret.as_deref() {
        Some(secret) if !secret.trim().is_empty() => match generate_totp_now(secret) {
            Ok((code, rem)) => (Some(code), Some(rem), None),
            Err(e) => (None, None, Some(e)),
        },
        _ => (None, None, None),
    };

    let api_key = acct.api_key_secret();
    let dto = AccountSecretsDto {
        id: acct.id,
        email: acct.email,
        api_key,
        password: acct.account_password,
        recovery_email: acct.recovery_email,
        totp_secret: acct.totp_secret,
        totp_code,
        totp_remaining_sec,
        totp_error,
    };

    let mut resp = (StatusCode::OK, Json(dto)).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate, max-age=0"),
    );
    resp.headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    resp
}

// ==================== 6. 更新账号备注 / 绑定节点 / 凭据档案（三态防误清） ====================

pub async fn api_update_agy_account(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<AccountUpdateRequest>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) else {
        return err_json(StatusCode::NOT_FOUND, "未找到指定账号");
    };

    if let Some(label) = req.label {
        let trimmed = label.trim();
        acct.label = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }

    if req.clear_plan_tier.unwrap_or(false) {
        acct.plan_tier = None;
    } else if let Some(tier) = req.plan_tier {
        let trimmed = tier.trim();
        acct.plan_tier = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_uppercase())
        };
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
        acct.bound_node_id = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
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
        acct.recovery_email = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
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

    let (active_email_hint, active_rt_hint) = coord.read_cached_local_active_hints();
    let dto = acct.to_public_dto(active_email_hint.as_deref(), active_rt_hint.as_deref());
    let _ = coord.store.save(&d);
    coord.bump_revision();
    ok_json(dto)
}

// ==================== 7. 删除账号记录 ====================

pub async fn api_delete_agy_account(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
    let before = d.accounts.len();
    d.accounts.retain(|a| a.id != id);
    if d.accounts.len() == before {
        return err_json(StatusCode::NOT_FOUND, "未找到指定账号");
    }
    let _ = coord.store.save(&d);
    drop(d);
    crate::verify_browser::remove_verify_profile_dir_for_account(&coord, &id);
    coord.bump_revision();
    ok_json(json!({ "removed": 1 }))
}

// ==================== 8. 单账号经绑定独立出口检活刷新 ====================

pub async fn api_refresh_agy_account(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    let _acct_guard = coord.account_refresh_lock(&id).lock_owned().await;
    let oauth_candidates = match resolve_oauth_candidates(&coord) {
        Ok(c) => c,
        Err(e) => return err_json(StatusCode::PRECONDITION_REQUIRED, e.to_string()),
    };

    let (rt, existing_at, existing_exp, existing_email, bound_node_id) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(acct) = d.accounts.iter().find(|a| a.id == id) else {
            return err_json(StatusCode::NOT_FOUND, "未找到指定账号");
        };
        let Some(rt) = acct.refresh_token.clone().filter(|s| !s.is_empty()) else {
            return err_json(StatusCode::BAD_REQUEST, "该账号缺少 Refresh Token，无法刷新");
        };
        (
            rt,
            acct.access_token.clone(),
            acct.expiry_timestamp,
            acct.email.clone(),
            acct.bound_node_id.clone(),
        )
    };

    let (landing, relay, iso) = match resolve_account_route(&coord, bound_node_id.as_deref()) {
        Ok(r) => r,
        Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
    };

    // 懒刷新保护：若现有 Access Token 距过期仍有 >5 分钟余量且非占位邮箱/非 Mock 测试，优先复用 AT 查配额，避免无意义消耗 RT
    let has_oauth_override = coord
        .oauth_endpoint_override
        .lock()
        .ok()
        .is_some_and(|g| g.is_some());
    let now_ts = Utc::now().timestamp();
    if !has_oauth_override && !is_placeholder_agy_email(&existing_email) {
        if let Some(ref at) = existing_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && existing_exp > now_ts + 300)
        {
            let userinfo_cfg = userinfo_only_oauth_cfg(&coord);
            if let Ok(u) = fetch_google_userinfo(
                &coord.connector,
                relay.as_ref(),
                &landing,
                &iso,
                &userinfo_cfg,
                at,
            )
            .await
            {
                let probe_outcome = probe_agy_cloudcode_outcome(
                    &coord,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    Some(at),
                )
                .await;
                let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) else {
                    return err_json(StatusCode::NOT_FOUND, "账号已被删除");
                };
                let mut resolved_email = None;
                if !is_placeholder_agy_email(&u.email) {
                    acct.email = u.email.clone();
                    resolved_email = Some(u.email);
                }
                if u.display_name.is_some() {
                    acct.display_name = u.display_name;
                }
                apply_cloudcode_probe_to_account(acct, probe_outcome, true);
                acct.last_refreshed_at = Some(Local::now().fixed_offset());
                let _ = deduplicate_accounts_locked(&mut d.accounts);
                let surviving = d
                    .accounts
                    .iter()
                    .find(|a| a.id == id)
                    .or_else(|| {
                        resolved_email.as_deref().and_then(|em| {
                            d.accounts.iter().find(|a| {
                                a.platform.eq_ignore_ascii_case("antigravity")
                                    && a.email.eq_ignore_ascii_case(em)
                            })
                        })
                    })
                    .cloned();
                let (ae, art) = coord.read_cached_local_active_hints();
                let active_id = select_unique_active_account_id(
                    d.accounts.iter().filter(|a| a.platform.eq_ignore_ascii_case("antigravity")),
                    ae.as_deref(),
                    art.as_deref(),
                    None,
                );
                let Some(surviving) = surviving else {
                    return err_json(StatusCode::NOT_FOUND, "账号已被合并或删除");
                };
                let mut dto = surviving.to_public_dto(ae.as_deref(), art.as_deref());
                dto.is_active = active_id.as_deref() == Some(surviving.id.as_str());
                let _ = coord.store.save(&d);
                coord.bump_revision();
                return ok_json(json!({ "ok": true, "nodeName": landing.name, "account": dto, "lazyReusedToken": true }));
            }
        }
    }

    match refresh_token_auto_match(&coord, relay.as_ref(), &landing, &iso, &oauth_candidates, &rt).await {
        Ok((tok, oauth_cfg)) => {
            let exp = Utc::now().timestamp() + tok.expires_in;
            let ui = fetch_google_userinfo(
                &coord.connector,
                relay.as_ref(),
                &landing,
                &iso,
                &oauth_cfg,
                &tok.access_token,
            )
            .await
            .ok();
            let probe_outcome = probe_agy_cloudcode_outcome(
                &coord,
                relay.as_ref(),
                &landing,
                &iso,
                Some(&tok.access_token),
            )
            .await;
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) else {
                return err_json(StatusCode::NOT_FOUND, "账号已被删除");
            };
            acct.access_token = Some(tok.access_token);
            if tok.id_token.is_some() {
                acct.id_token = tok.id_token;
            }
            acct.expiry_timestamp = exp;
            let mut resolved_email = None;
            if let Some(u) = ui {
                if !is_placeholder_agy_email(&u.email) {
                    acct.email = u.email.clone();
                    resolved_email = Some(u.email);
                }
                if u.display_name.is_some() {
                    acct.display_name = u.display_name;
                }
            }
            apply_cloudcode_probe_to_account(acct, probe_outcome, true);
            acct.last_refreshed_at = Some(Local::now().fixed_offset());
            let _ = deduplicate_accounts_locked(&mut d.accounts);
            let surviving = d
                .accounts
                .iter()
                .find(|a| a.id == id)
                .or_else(|| {
                    resolved_email.as_deref().and_then(|em| {
                        d.accounts.iter().find(|a| {
                            a.platform.eq_ignore_ascii_case("antigravity")
                                && a.email.eq_ignore_ascii_case(em)
                        })
                    })
                })
                .cloned();
            let (ae, art) = coord.read_cached_local_active_hints();
            let active_id = select_unique_active_account_id(
                d.accounts.iter().filter(|a| a.platform.eq_ignore_ascii_case("antigravity")),
                ae.as_deref(),
                art.as_deref(),
                None,
            );
            let Some(surviving) = surviving else {
                return err_json(StatusCode::NOT_FOUND, "账号已被合并或删除");
            };
            let mut dto = surviving.to_public_dto(ae.as_deref(), art.as_deref());
            dto.is_active = active_id.as_deref() == Some(surviving.id.as_str());
            let _ = coord.store.save(&d);
            coord.bump_revision();
            ok_json(json!({ "ok": true, "nodeName": landing.name, "account": dto }))
        }
        Err(OAuthError::Revoked(msg)) => {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) {
                acct.status = "revoked".to_string();
                acct.last_error = Some(msg.clone());
                let _ = coord.store.save(&d);
            }
            coord.bump_revision();
            err_json(StatusCode::UNAUTHORIZED, msg)
        }
        Err(e) => {
            let msg = e.to_string();
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) {
                acct.last_error = Some(msg.clone());
                let _ = coord.store.save(&d);
            }
            coord.bump_revision();
            err_json(StatusCode::BAD_GATEWAY, msg)
        }
    }
}

/// 记录旧缓存一次性升级迁刷尝试时间，避免网络/账号异常时每分钟重复重试
fn legacy_migration_attempt_map() -> &'static std::sync::Mutex<std::collections::HashMap<String, i64>> {
    static MAP: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, i64>>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

const LEGACY_MIGRATION_COOLDOWN_SECS: i64 = 30 * 60;
const AGY_DORMANT_KEEPALIVE_SECS: i64 = 7 * 24 * 3600;
/// 非使用中健康待命号每日低频错峰自检周期（24 小时，零批量关联风控且当天即可自动发现异常）
const AGY_STANDBY_HEALTH_CHECK_SECS: i64 = 24 * 3600;
/// 已被标为待验证/地区受限账号的退避自愈复检周期（6 小时，避免高频撞 403 同时支持外部过验后自动转绿）
const AGY_VERIFY_BACKOFF_RECHECK_SECS: i64 = 6 * 3600;

/// 供专线隔离验证浏览器守护协程调用的轻量静默探测与落盘（支持 8 秒伴随检测与关窗兜底复检）
/// 返回 `Ok(true)` 表示目标账号当前已通过验证并处于 Healthy 绿灯状态
pub(crate) async fn probe_and_update_agy_account_quiet(
    coord: &Arc<HubCoordinator>,
    id: &str,
) -> Result<bool, String> {
    if coord.shutdown_token.is_cancelled() {
        return Ok(false);
    }
    let _acct_guard = coord.account_refresh_lock(id).lock_owned().await;
    let (rt_opt, existing_at, exp_ts, bound_node_id) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let Some(acct) = d
            .accounts
            .iter()
            .find(|a| a.id == id && a.platform.eq_ignore_ascii_case("antigravity"))
        else {
            return Err("目标账号已不存在".to_string());
        };
        (
            acct.refresh_token.clone().filter(|s| !s.trim().is_empty()),
            acct.access_token.clone(),
            acct.expiry_timestamp,
            acct.bound_node_id.clone(),
        )
    };

    let (landing, relay, iso) = resolve_account_route(coord, bound_node_id.as_deref())?;
    let now_ts = Utc::now().timestamp();
    let mut active_token = existing_at.filter(|s| !s.trim().is_empty() && exp_ts > now_ts + 120);
    let mut refreshed_token: Option<(String, Option<String>, i64)> = None;

    let mut outcome = if let Some(ref at) = active_token {
        probe_agy_cloudcode_outcome(coord, relay.as_ref(), &landing, &iso, Some(at)).await
    } else {
        AgyCloudCodeProbeOutcome::Unavailable("本地 Access Token 已过期".to_string())
    };

    if matches!(outcome, AgyCloudCodeProbeOutcome::Unavailable(_)) {
        if let (Some(rt), Ok(cands)) = (rt_opt.as_deref(), resolve_oauth_candidates(coord)) {
            match refresh_token_auto_match(coord, relay.as_ref(), &landing, &iso, &cands, rt).await {
                Ok((tok, _cfg)) => {
                    let new_exp = Utc::now().timestamp() + tok.expires_in;
                    active_token = Some(tok.access_token.clone());
                    refreshed_token = Some((tok.access_token.clone(), tok.id_token, new_exp));
                    outcome = probe_agy_cloudcode_outcome(
                        coord,
                        relay.as_ref(),
                        &landing,
                        &iso,
                        active_token.as_deref(),
                    )
                    .await;
                }
                Err(OAuthError::Revoked(msg)) => {
                    let safe_msg = HubEventLogger::redact_secrets(&msg);
                    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) {
                        acct.status = "revoked".to_string();
                        acct.last_error = Some(safe_msg);
                        let _ = coord.store.save(&d);
                    }
                    drop(d);
                    coord.bump_revision();
                    return Ok(false);
                }
                Err(_) => return Ok(false),
            }
        }
    }

    let is_healthy_now = matches!(outcome, AgyCloudCodeProbeOutcome::Healthy { .. });
    let should_persist = is_healthy_now
        || is_deterministic_cloudcode_block(&outcome)
        || refreshed_token.is_some();

    if should_persist {
        let mut changed = false;
        {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) {
                let prev_status = acct.status.clone();
                let prev_verify_url = acct.provider_meta.get("verify_url").cloned();
                if let Some((at, idt, new_exp)) = refreshed_token {
                    acct.access_token = Some(at);
                    if idt.is_some() {
                        acct.id_token = idt;
                    }
                    acct.expiry_timestamp = new_exp;
                    acct.last_refreshed_at = Some(Local::now().fixed_offset());
                    changed = true;
                }
                if apply_cloudcode_probe_to_account(acct, outcome, false) {
                    acct.last_refreshed_at = Some(Local::now().fixed_offset());
                    changed = true;
                } else if acct.status != prev_status
                    || acct.provider_meta.get("verify_url") != prev_verify_url.as_ref()
                {
                    acct.last_refreshed_at = Some(Local::now().fixed_offset());
                    changed = true;
                }
                if changed {
                    let _ = coord.store.save(&d);
                }
            }
        }
        if changed {
            coord.bump_revision();
        }
    }

    Ok(is_healthy_now)
}

/// 计算单账号的常规后台配额刷新间隔（秒）。
/// - 当前使用中账号：按 `active_mins`（1~120 分钟；0 表示关闭）。
/// - 非使用中账号：若开启 `refresh_all` 则跟随 `active_mins`；否则若设置了 `inactive_mins > 0` 则按独立低频周期（5~10080 分钟）；否则返回 `None`（仅走 7 天休眠保活）。
pub(crate) fn resolve_account_refresh_wait_secs(
    is_active: bool,
    active_mins: i32,
    refresh_all: bool,
    inactive_mins: i32,
) -> Option<i64> {
    if is_active || refresh_all {
        if active_mins <= 0 {
            return None;
        }
        Some((i64::from(active_mins.clamp(1, 120)) * 60).max(60))
    } else if inactive_mins > 0 {
        Some((i64::from(inactive_mins.clamp(5, 10080)) * 60).max(60))
    } else {
        None
    }
}

/// 后台定时静默刷新到期的 Antigravity 账号配额（尊重 60s 缓存防抖、激活号/非使用中号独立刷新周期、单号专属出口隔离，并对休眠超 7 天账号低频保活防闲置过期）
pub async fn refresh_due_agy_accounts_background(coord: &Arc<HubCoordinator>) -> bool {
    let (interval_mins, refresh_all, inactive_mins, candidates_snapshot) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let mins = d.preferences.account_quota_refresh_minutes;
        if d.accounts.is_empty() {
            return false;
        }
        let all = d.preferences.account_quota_refresh_all;
        let inactive_mins = d.preferences.inactive_account_quota_refresh_minutes;
        let (ae, art) = coord.read_cached_local_active_hints();
        let active_id = select_unique_active_account_id(
            d.accounts.iter().filter(|a| a.platform.eq_ignore_ascii_case("antigravity")),
            ae.as_deref(),
            art.as_deref(),
            None,
        );
        let now_ts = Utc::now().timestamp();
        let attempt_map = legacy_migration_attempt_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        // (is_active, is_legacy_migration, is_keepalive, needs_identity_heal, id, rt, existing_at, exp_ts, bound_node_id)
        let mut due: Vec<(bool, bool, bool, bool, String, String, Option<String>, i64, Option<String>)> =
            Vec::new();
        for a in &d.accounts {
            if !a.platform.eq_ignore_ascii_case("antigravity") {
                continue;
            }
            if a.status.eq_ignore_ascii_case("revoked") || a.status.eq_ignore_ascii_case("banned") {
                continue;
            }
            let Some(rt) = a.refresh_token.clone().filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let is_active = active_id.as_deref() == Some(a.id.as_str());
            let is_verify_pending = is_verify_pending_status(&a.status);

            // 已被识别为待验证 / 地区受限的账号：禁止每分钟或每 30m 撞 403，降频为每 6 小时退避自愈复检
            if is_verify_pending {
                if mins <= 0 {
                    continue;
                }
                let last_check = a
                    .last_refreshed_at
                    .map(|dt| dt.timestamp())
                    .unwrap_or_else(|| a.created_at.timestamp())
                    .max(attempt_map.get(&a.id).copied().unwrap_or(0));
                if now_ts - last_check >= AGY_VERIFY_BACKOFF_RECHECK_SECS {
                    due.push((
                        is_active,
                        false,
                        false,
                        false,
                        a.id.clone(),
                        rt,
                        a.access_token.clone(),
                        a.expiry_timestamp,
                        a.bound_node_id.clone(),
                    ));
                }
                continue;
            }

            let needs_identity_heal = is_placeholder_agy_email(&a.email);

            // 旧版缓存检测：从未拉取过、或 source 不是新版 cloudcode_summary、或含非规范旧桶 key，或历史占位邮箱待自愈
            let needs_legacy_migration = needs_identity_heal
                || a.quota
                    .as_ref()
                    .is_none_or(|q| !is_canonical_agy_quota_snapshot(q));

            if needs_legacy_migration {
                let last_attempt = attempt_map.get(&a.id).copied().unwrap_or(0);
                if now_ts - last_attempt >= LEGACY_MIGRATION_COOLDOWN_SECS {
                    due.push((
                        is_active,
                        true,
                        false,
                        needs_identity_heal,
                        a.id.clone(),
                        rt,
                        a.access_token.clone(),
                        a.expiry_timestamp,
                        a.bound_node_id.clone(),
                    ));
                    continue;
                }
            }

            // 休眠号 7 天低频保活心跳：定期为闲置号轻刷一次 RT 防闲置过期
            let last_ref_ts = a
                .last_refreshed_at
                .map(|dt| dt.timestamp())
                .unwrap_or_else(|| a.created_at.timestamp());
            let dormant_keepalive_due = !is_active
                && now_ts - last_ref_ts >= AGY_DORMANT_KEEPALIVE_SECS
                && now_ts - attempt_map.get(&a.id).copied().unwrap_or(0) >= LEGACY_MIGRATION_COOLDOWN_SECS;
            if dormant_keepalive_due {
                due.push((
                    false,
                    false,
                    true,
                    needs_identity_heal,
                    a.id.clone(),
                    rt,
                    a.access_token.clone(),
                    a.expiry_timestamp,
                    a.bound_node_id.clone(),
                ));
                continue;
            }

            // 常规刷新周期：非使用中待命号若未配置高频待命周期且总自动刷新开启（mins > 0），
            // 默认每 24 小时错峰低频静默自检一次，确保备用号中途被 Google 抽查验证当天即可自动发现并提示
            let effective_wait = resolve_account_refresh_wait_secs(is_active, mins, all, inactive_mins)
                .or_else(|| {
                    if !is_active && mins > 0 {
                        Some(AGY_STANDBY_HEALTH_CHECK_SECS)
                    } else {
                        None
                    }
                });
            let Some(target_wait) = effective_wait else {
                continue;
            };
            let last_sync = a
                .quota
                .as_ref()
                .and_then(|q| q.fetched_at)
                .map(|dt| dt.timestamp())
                .or_else(|| a.last_refreshed_at.map(|dt| dt.timestamp()))
                .unwrap_or(0);
            if now_ts - last_sync < target_wait {
                continue;
            }
            if !is_active {
                let retry_cooldown = target_wait.min(LEGACY_MIGRATION_COOLDOWN_SECS);
                let last_attempt = attempt_map.get(&a.id).copied().unwrap_or(0);
                if now_ts - last_attempt < retry_cooldown {
                    continue;
                }
            }
            due.push((
                is_active,
                false,
                false,
                needs_identity_heal,
                a.id.clone(),
                rt,
                a.access_token.clone(),
                a.expiry_timestamp,
                a.bound_node_id.clone(),
            ));
        }
        // 优先刷新当前激活账号，其次一次性升级迁刷/占位邮箱自愈账号，最后休眠保活账号
        due.sort_by_key(|item| (!item.0, !item.1, item.2));
        (mins, all, inactive_mins, due)
    };

    if candidates_snapshot.is_empty() {
        return false;
    }

    let oauth_candidates = resolve_oauth_candidates(coord).ok();
    let userinfo_cfg = userinfo_only_oauth_cfg(coord);
    let (local_active_email_hint, _) = coord.read_cached_local_active_hints();
    let mut changed = false;
    let mut quota_updated_cnt = 0usize;
    let mut token_only_cnt = 0usize;
    let mut migrated_cnt = 0usize;

    for (idx, (is_active, is_migration, is_keepalive, needs_identity_heal, id, rt, existing_at, exp_ts, bound_node_id)) in
        candidates_snapshot.into_iter().enumerate()
    {
        if coord.shutdown_token.is_cancelled() {
            break;
        }
        if idx > 0 {
            tokio::time::sleep(Duration::from_millis(800)).await;
        }
        let _acct_guard = coord.account_refresh_lock(&id).lock_owned().await;
        if is_migration || is_keepalive || !is_active {
            if let Ok(mut map) = legacy_migration_attempt_map().lock() {
                map.insert(id.clone(), Utc::now().timestamp());
            }
        }
        let Ok((landing, relay, iso)) = resolve_account_route(coord, bound_node_id.as_deref()) else {
            continue;
        };

        let now_ts = Utc::now().timestamp();
        let mut active_token = if is_keepalive {
            None
        } else {
            existing_at.filter(|s| !s.trim().is_empty() && exp_ts > now_ts + 300)
        };
        let mut new_token_info: Option<(String, Option<String>, i64)> = None;

        // 优先复用未过期的 Access Token 直接探测 Cloud Code 状态与配额，零额外 OAuth 刷新开销
        let mut probe_outcome = if let Some(ref at) = active_token {
            probe_agy_cloudcode_outcome(coord, relay.as_ref(), &landing, &iso, Some(at)).await
        } else {
            AgyCloudCodeProbeOutcome::Unavailable("本地 Access Token 需续期".to_string())
        };

        // 若 Access Token 已过期、需休眠保活或探测暂不可用（非确定性 403 验证阻断），再走专属节点刷新一次 OAuth Token
        let mut refresh_err: Option<OAuthError> = None;
        if is_keepalive
            || matches!(probe_outcome, AgyCloudCodeProbeOutcome::Unavailable(_))
            || (needs_identity_heal && active_token.is_none())
        {
            if let Some(ref cands) = oauth_candidates {
                match refresh_token_auto_match(coord, relay.as_ref(), &landing, &iso, cands, &rt).await {
                    Ok((tok, _cfg)) => {
                        let new_exp = Utc::now().timestamp() + tok.expires_in;
                        active_token = Some(tok.access_token.clone());
                        new_token_info = Some((tok.access_token.clone(), tok.id_token, new_exp));
                        probe_outcome = probe_agy_cloudcode_outcome(
                            coord,
                            relay.as_ref(),
                            &landing,
                            &iso,
                            active_token.as_deref(),
                        )
                        .await;
                        if is_keepalive {
                            HubEventLogger::default_logger().info(
                                "ACCOUNT",
                                format!("Antigravity 休眠号 7 天保活刷新成功（出口={}）", landing.name),
                            );
                        }
                    }
                    Err(e) => {
                        refresh_err = Some(e);
                    }
                }
            }
        }

        if let Some(err) = refresh_err {
            let direct_hint = if landing.protocol == aph_core::ProxyProtocol::DIRECT_PHYSICAL {
                "（当前绑定物理直连通道，若无法直连 Google 请改绑代理节点）"
            } else {
                ""
            };
            match err {
                OAuthError::Revoked(msg) => {
                    let safe_msg = HubEventLogger::redact_secrets(&msg);
                    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(acct_email) = d.accounts.iter_mut().find(|a| a.id == id).map(|acct| {
                        acct.status = "revoked".to_string();
                        acct.last_error = Some(safe_msg.clone());
                        acct.email.clone()
                    }) {
                        let _ = coord.store.save(&d);
                        changed = true;
                        HubEventLogger::default_logger().warn(
                            "ACCOUNT",
                            format!("后台刷新检测到 Antigravity 账号 ({acct_email}) Refresh Token 已吊销：{safe_msg}"),
                        );
                    }
                    drop(d);
                    coord.bump_revision();
                }
                other => {
                    let safe_msg = HubEventLogger::redact_secrets(&format!("{other}{direct_hint}"));
                    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(acct_email) = d.accounts.iter_mut().find(|a| a.id == id).map(|acct| {
                        acct.last_error = Some(safe_msg.clone());
                        acct.email.clone()
                    }) {
                        let _ = coord.store.save(&d);
                        changed = true;
                        HubEventLogger::default_logger().warn(
                            "ACCOUNT",
                            format!(
                                "后台{}Antigravity 账号 ({acct_email}) 失败（出口={}）：{safe_msg}",
                                if is_keepalive { "休眠保活 " } else { "刷新 " },
                                landing.name
                            ),
                        );
                    }
                    drop(d);
                    coord.bump_revision();
                }
            }
            continue;
        }

        // 若该账号曾因历史版本被记为 local-xxxx@antigravity.local 占位邮箱，后台自动自愈真实邮箱与昵称
        let mut healed_identity: Option<(String, Option<String>)> = None;
        if needs_identity_heal {
            if let Some(ref at) = active_token {
                if let Ok(u) = fetch_google_userinfo(
                    &coord.connector,
                    relay.as_ref(),
                    &landing,
                    &iso,
                    &userinfo_cfg,
                    at,
                )
                .await
                {
                    if !is_placeholder_agy_email(&u.email) {
                        healed_identity = Some((u.email, u.display_name));
                    }
                }
            }
            if healed_identity.is_none() && is_active {
                if let Some(ref em) = local_active_email_hint {
                    if !is_placeholder_agy_email(em) {
                        healed_identity = Some((em.clone(), None));
                    }
                }
            }
        }

        let probe_unavailable_reason = match &probe_outcome {
            AgyCloudCodeProbeOutcome::Unavailable(reason) => Some(reason.clone()),
            _ => None,
        };
        let probe_has_buckets = matches!(
            &probe_outcome,
            AgyCloudCodeProbeOutcome::Healthy { snapshot, .. } if !snapshot.buckets.is_empty()
        );
        let has_probe_update = matches!(probe_outcome, AgyCloudCodeProbeOutcome::Healthy { .. })
            || is_deterministic_cloudcode_block(&probe_outcome);

        if has_probe_update || new_token_info.is_some() || healed_identity.is_some() {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) {
                let acct_email_for_log = acct.email.clone();
                if let Some((at, idt, new_exp)) = new_token_info {
                    acct.access_token = Some(at);
                    if idt.is_some() {
                        acct.id_token = idt;
                    }
                    acct.expiry_timestamp = new_exp;
                    acct.last_refreshed_at = Some(Local::now().fixed_offset());
                }
                let mut email_healed = false;
                if let Some((real_email, real_name)) = healed_identity {
                    acct.email = real_email;
                    email_healed = true;
                    if real_name.is_some() {
                        acct.display_name = real_name;
                    }
                }
                let is_healthy_probe = apply_cloudcode_probe_to_account(acct, probe_outcome, true);
                if is_healthy_probe {
                    acct.last_refreshed_at = Some(Local::now().fixed_offset());
                    if probe_has_buckets {
                        quota_updated_cnt += 1;
                    } else {
                        token_only_cnt += 1;
                    }
                    if is_migration
                        && acct
                            .quota
                            .as_ref()
                            .is_some_and(is_canonical_agy_quota_snapshot)
                    {
                        migrated_cnt += 1;
                    }
                } else if has_probe_update {
                    acct.last_refreshed_at = Some(Local::now().fixed_offset());
                } else {
                    token_only_cnt += 1;
                    if let Some(reason) = probe_unavailable_reason.as_deref() {
                        let safe_reason = HubEventLogger::redact_secrets(reason);
                        HubEventLogger::default_logger().warn(
                            "ACCOUNT",
                            format!(
                                "Antigravity 账号 ({acct_email_for_log}) 仅完成 Token 续期，配额探测暂不可用已保留旧缓存（出口={}）：{safe_reason}",
                                landing.name
                            ),
                        );
                    }
                }
                if email_healed {
                    let _ = deduplicate_accounts_locked(&mut d.accounts);
                }
                let _ = coord.store.save(&d);
                changed = true;
            }
            drop(d);
            // 每迁刷完一个账号立即推送前端修订号，避免等待整批结束
            coord.bump_revision();
        }
    }

    if quota_updated_cnt > 0 || token_only_cnt > 0 {
        let scope_label = if refresh_all {
            "全部同频".to_string()
        } else if inactive_mins > 0 {
            format!("激活号/待命{inactive_mins}m")
        } else {
            "当前激活号".to_string()
        };
        if quota_updated_cnt > 0 {
            let token_suffix = if token_only_cnt > 0 {
                format!(" · 另 {token_only_cnt} 个仅续期 Token（配额暂不可用已保留旧缓存）")
            } else {
                String::new()
            };
            HubEventLogger::default_logger().info(
                "ACCOUNT",
                format!(
                    "后台自动同步完成：已更新 {quota_updated_cnt} 个 Antigravity 账号配额（含旧缓存升级迁刷 {migrated_cnt} 个{token_suffix} · 周期={interval_mins}m · 范围={scope_label}）",
                ),
            );
        } else {
            HubEventLogger::default_logger().info(
                "ACCOUNT",
                format!(
                    "后台自动同步完成：仅续期 {token_only_cnt} 个 Antigravity 账号 Token（配额探测暂不可用，已保留既有缓存 · 周期={interval_mins}m · 范围={scope_label}）",
                ),
            );
        }
    }
    changed
}

/// 流量感知智能准实时触发：定向轻刷当前唯一激活的 Antigravity 账号配额
/// - 严格校验最小防抖冷却期与单账号非阻塞互斥锁（`try_lock_owned`），绝不与常规巡检或手动检活撞车
/// - 优先复用有效期内缓存 `access_token`，零额外 OAuth Refresh Token 开销
pub async fn refresh_active_agy_account_smart(
    coord: &Arc<HubCoordinator>,
    min_cooldown_secs: i64,
) -> bool {
    if coord.shutdown_token.is_cancelled() {
        return false;
    }
    let min_wait = min_cooldown_secs.max(15);
    let target_id = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if d.accounts.is_empty() {
            return false;
        }
        let (ae, art) = coord.read_cached_local_active_hints();
        let active_id = select_unique_active_account_id(
            d.accounts
                .iter()
                .filter(|a| a.platform.eq_ignore_ascii_case("antigravity")),
            ae.as_deref(),
            art.as_deref(),
            None,
        );
        let Some(aid) = active_id else {
            return false;
        };
        let now_ts = Utc::now().timestamp();
        d.accounts.iter().find(|a| a.id == aid).and_then(|a| {
            if a.status.eq_ignore_ascii_case("revoked")
                || a.status.eq_ignore_ascii_case("banned")
                || is_verify_pending_status(&a.status)
            {
                return None;
            }
            a.refresh_token.as_deref().filter(|s| !s.trim().is_empty())?;
            let last_sync = a
                .quota
                .as_ref()
                .and_then(|q| q.fetched_at)
                .map(|dt| dt.timestamp())
                .unwrap_or(0);
            if now_ts - last_sync < min_wait {
                return None;
            }
            Some(a.id.clone())
        })
    };

    let Some(id) = target_id else {
        return false;
    };

    let Ok(_acct_guard) = coord.account_refresh_lock(&id).try_lock_owned() else {
        return false;
    };

    // 加锁后二次核对最新快照，防止另一协程刚完成刷新
    let (rt, existing_at, exp_ts, bound_node_id) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let now_ts = Utc::now().timestamp();
        let Some(latest) = d.accounts.iter().find(|a| a.id == id) else {
            return false;
        };
        if latest.status.eq_ignore_ascii_case("revoked")
            || latest.status.eq_ignore_ascii_case("banned")
            || is_verify_pending_status(&latest.status)
        {
            return false;
        }
        let Some(fresh_rt) = latest
            .refresh_token
            .clone()
            .filter(|s| !s.trim().is_empty())
        else {
            return false;
        };
        let last_sync = latest
            .quota
            .as_ref()
            .and_then(|q| q.fetched_at)
            .map(|dt| dt.timestamp())
            .unwrap_or(0);
        if now_ts - last_sync < min_wait {
            return false;
        }
        (
            fresh_rt,
            latest.access_token.clone(),
            latest.expiry_timestamp,
            latest.bound_node_id.clone(),
        )
    };

    let Ok((landing, relay, iso)) = resolve_account_route(coord, bound_node_id.as_deref()) else {
        return false;
    };
    let now_ts = Utc::now().timestamp();
    let mut active_token = existing_at.filter(|s| !s.trim().is_empty() && exp_ts > now_ts + 300);
    let mut new_token_info: Option<(String, Option<String>, i64)> = None;

    let mut probe_outcome = if let Some(ref at) = active_token {
        probe_agy_cloudcode_outcome(coord, relay.as_ref(), &landing, &iso, Some(at)).await
    } else {
        AgyCloudCodeProbeOutcome::Unavailable("本地 Access Token 需续期".to_string())
    };

    if matches!(probe_outcome, AgyCloudCodeProbeOutcome::Unavailable(_)) {
        if let Ok(cands) = resolve_oauth_candidates(coord) {
            match refresh_token_auto_match(coord, relay.as_ref(), &landing, &iso, &cands, &rt).await
            {
                Ok((tok, _cfg)) => {
                    let new_exp = Utc::now().timestamp() + tok.expires_in;
                    active_token = Some(tok.access_token.clone());
                    new_token_info = Some((tok.access_token.clone(), tok.id_token, new_exp));
                    probe_outcome = probe_agy_cloudcode_outcome(
                        coord,
                        relay.as_ref(),
                        &landing,
                        &iso,
                        active_token.as_deref(),
                    )
                    .await;
                }
                Err(OAuthError::Revoked(msg)) => {
                    let safe_msg = HubEventLogger::redact_secrets(&msg);
                    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) {
                        acct.status = "revoked".to_string();
                        acct.last_error = Some(safe_msg);
                        let _ = coord.store.save(&d);
                    }
                    drop(d);
                    coord.bump_revision();
                    return true;
                }
                Err(_) => return false,
            }
        }
    }

    let has_probe_update = matches!(probe_outcome, AgyCloudCodeProbeOutcome::Healthy { .. })
        || is_deterministic_cloudcode_block(&probe_outcome);

    if has_probe_update || new_token_info.is_some() {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(acct) = d.accounts.iter_mut().find(|a| a.id == id) {
            if let Some((at, idt, new_exp)) = new_token_info {
                acct.access_token = Some(at);
                if idt.is_some() {
                    acct.id_token = idt;
                }
                acct.expiry_timestamp = new_exp;
                acct.last_refreshed_at = Some(Local::now().fixed_offset());
            }
            apply_cloudcode_probe_to_account(acct, probe_outcome, true);
            if has_probe_update {
                acct.last_refreshed_at = Some(Local::now().fixed_offset());
            }
            let _ = coord.store.save(&d);
        }
        drop(d);
        coord.bump_revision();
        return true;
    }

    false
}

// ==================== 9. 一键切号并联动专线启动（互斥锁 + 预检先行 + 失败回滚） ====================

pub async fn api_switch_agy_account(
    State(coord): State<Arc<HubCoordinator>>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<AccountSwitchRequest>,
) -> ApiResult {
    let _switch_guard = coord.switch_lock.lock().await;
    let auto_restart = req.auto_restart.unwrap_or(true);
    let sync_seat_node = req.sync_seat_node.unwrap_or(true);
    let reset_usage_anchor = req.reset_usage_anchor.unwrap_or(false);

    let target_acct = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.accounts.iter().find(|a| a.id == id).cloned()
    };
    let Some(mut target_acct) = target_acct else {
        return err_json(StatusCode::NOT_FOUND, "未找到目标账号");
    };
    let Some(rt) = target_acct
        .refresh_token
        .clone()
        .filter(|s| !s.trim().is_empty())
    else {
        return err_json(StatusCode::BAD_REQUEST, "该账号缺少 Refresh Token，无法切号");
    };

    let mut steps: Vec<Value> = Vec::new();

    // Step 1: 解析目标出口线路；若账号未绑专属节点且席位主线离线无中转，自动容灾到可用在线节点防重启后 Fail-Close 断网
    let has_explicit_acct_node = target_acct
        .bound_node_id
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let (mut landing, mut relay, iso) =
        match resolve_account_route(&coord, target_acct.bound_node_id.as_deref()) {
            Ok(r) => r,
            Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
        };

    let agy_seat_for_guard = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case("agy"))
            .cloned()
    };

    let mut auto_failover_node_id: Option<String> = None;
    let mut auto_failover_from_name: Option<String> = None;
    if !has_explicit_acct_node
        && relay.is_none()
        && landing.protocol != aph_core::ProxyProtocol::DIRECT_PHYSICAL
        && (!landing.enabled || landing.status.eq_ignore_ascii_case("offline"))
    {
        let fallback_opt = {
            let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            select_healthy_fallback_node_for_seat(&d, agy_seat_for_guard.as_ref(), &landing)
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

    if let Some(ref seat) = agy_seat_for_guard {
        if seat
            .expected_country_code
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty())
        {
            let check = coord
                .health_checker
                .check_seat_country_guard(seat, Some(&landing), &iso, relay.as_ref())
                .await;
            if !check.passed {
                return err_json(
                    StatusCode::PRECONDITION_FAILED,
                    format!("切号前国家门禁预检拦截（未关闭当前窗口）：{}", check.reason),
                );
            }
            steps.push(json!({ "step": "preflight", "ok": true, "detail": format!("出口线路「{}」国家门禁预检通过 ({})", landing.name, check.exit_ip) }));
        } else {
            steps.push(json!({ "step": "preflight", "ok": true, "detail": format!("目标专属出口线路：{}", landing.name) }));
        }
    }

    // Step 2: 经目标专属节点刷新 Access Token（加单账号互斥锁防止与后台巡检并发）
    let _acct_guard = coord.account_refresh_lock(&id).lock_owned().await;
    let now_ts = Utc::now().timestamp();
    let mut refresh_network_err: Option<String> = None;
    let fresh_bundle = match resolve_oauth_candidates(&coord) {
        Ok(candidates) => {
            match refresh_token_auto_match(&coord, relay.as_ref(), &landing, &iso, &candidates, &rt).await {
                Ok((tok, _cfg)) => {
                    let exp_ts = now_ts + tok.expires_in;
                    let expiry_rfc = (Utc::now() + ChronoDuration::seconds(tok.expires_in)).to_rfc3339();
                    target_acct.access_token = Some(tok.access_token.clone());
                    if tok.id_token.is_some() {
                        target_acct.id_token = tok.id_token.clone();
                    }
                    target_acct.expiry_timestamp = exp_ts;
                    target_acct.status = "valid".to_string();
                    target_acct.last_error = None;
                    target_acct.last_refreshed_at = Some(Local::now().fixed_offset());
                    steps.push(json!({ "step": "refresh", "ok": true, "detail": format!("已通过「{}」刷新最新 Access Token", landing.name) }));
                    AntigravityTokenBundle {
                        access_token: tok.access_token,
                        token_type: tok.token_type,
                        refresh_token: rt.clone(),
                        expiry: expiry_rfc,
                        expiry_timestamp: exp_ts,
                        id_token: target_acct.id_token.clone(),
                        email: (!is_placeholder_agy_email(&target_acct.email))
                            .then(|| target_acct.email.clone()),
                    }
                }
                Err(OAuthError::Revoked(msg)) => {
                    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(a) = d.accounts.iter_mut().find(|a| a.id == id) {
                        a.status = "revoked".to_string();
                        a.last_error = Some(msg.clone());
                        let _ = coord.store.save(&d);
                    }
                    coord.bump_revision();
                    return err_json(
                        StatusCode::UNAUTHORIZED,
                        format!("切号已保护中止（未关闭当前窗口）：{msg}"),
                    );
                }
                Err(e) => {
                    // 非吊销类瞬时网络/代理抖动（如 TLS 解密失败）：若本地缓存的 Access Token 仍未过期，暂存网络异常待 Step 2.5 联合判定
                    if let Some(existing_at) = target_acct
                        .access_token
                        .clone()
                        .filter(|s| !s.trim().is_empty() && target_acct.expiry_timestamp > now_ts + 60)
                    {
                        refresh_network_err = Some(e.to_string());
                        let exp_ts = target_acct.expiry_timestamp;
                        let expiry_rfc = chrono::DateTime::<Utc>::from_timestamp(exp_ts, 0)
                            .unwrap_or_else(|| Utc::now() + ChronoDuration::minutes(30))
                            .to_rfc3339();
                        steps.push(json!({
                            "step": "refresh",
                            "ok": true,
                            "detail": format!("专线刷新遇瞬时波动（{e}），暂借仍有效的 Access Token 进入链路可用性复核")
                        }));
                        AntigravityTokenBundle {
                            access_token: existing_at,
                            token_type: "Bearer".to_string(),
                            refresh_token: rt.clone(),
                            expiry: expiry_rfc,
                            expiry_timestamp: exp_ts,
                            id_token: target_acct.id_token.clone(),
                            email: (!is_placeholder_agy_email(&target_acct.email))
                                .then(|| target_acct.email.clone()),
                        }
                    } else {
                        return err_json(
                            StatusCode::BAD_GATEWAY,
                            format!("经专线刷新 Token 失败（未关闭当前窗口）：{e}"),
                        );
                    }
                }
            }
        }
        Err(cfg_err) => {
            // 若该账号已存有 Access Token（例如本机捕获号）仍允许直接切换凭据
            if let Some(existing_at) = target_acct
                .access_token
                .clone()
                .filter(|s| !s.trim().is_empty())
            {
                let exp_ts = if target_acct.expiry_timestamp > now_ts {
                    target_acct.expiry_timestamp
                } else {
                    now_ts + 3000
                };
                let expiry_rfc = chrono::DateTime::<Utc>::from_timestamp(exp_ts, 0)
                    .unwrap_or_else(|| Utc::now() + ChronoDuration::minutes(50))
                    .to_rfc3339();
                steps.push(json!({ "step": "refresh", "ok": true, "detail": "复用本地已存 Access Token 切号" }));
                AntigravityTokenBundle {
                    access_token: existing_at,
                    token_type: "Bearer".to_string(),
                    refresh_token: rt.clone(),
                    expiry: expiry_rfc,
                    expiry_timestamp: exp_ts,
                    id_token: target_acct.id_token.clone(),
                    email: (!is_placeholder_agy_email(&target_acct.email))
                        .then(|| target_acct.email.clone()),
                }
            } else {
                return err_json(StatusCode::PRECONDITION_REQUIRED, cfg_err.to_string());
            }
        }
    };

    // Step 2.5: 关闭当前运行中的 Antigravity IDE 窗口前，先对目标账号执行一次无损 Cloud Code 预检
    // 若目标账号需完成 Google 安全验证或节点地区受限且用户未显式强制切入，立即中止并保持当前 IDE 不断线
    let force_switch = req.force_switch.unwrap_or(false);
    let preflight_probe = probe_agy_cloudcode_outcome(
        &coord,
        relay.as_ref(),
        &landing,
        &iso,
        Some(&fresh_bundle.access_token),
    )
    .await;
    match preflight_probe {
        AgyCloudCodeProbeOutcome::Healthy {
            snapshot,
            auto_onboarded,
        } => {
            apply_cloudcode_probe_to_account(
                &mut target_acct,
                AgyCloudCodeProbeOutcome::Healthy {
                    snapshot,
                    auto_onboarded,
                },
                false,
            );
            steps.push(json!({
                "step": "verify_preflight",
                "ok": true,
                "detail": if auto_onboarded {
                    "已自动完成新号 Cloud Code 开通并确认账号可用"
                } else {
                    "Cloud Code 可用性预检通过"
                }
            }));
        }
        block @ (AgyCloudCodeProbeOutcome::VerifyRequired { .. }
        | AgyCloudCodeProbeOutcome::RegionBlocked { .. }
        | AgyCloudCodeProbeOutcome::Banned { .. }) => {
            apply_cloudcode_probe_to_account(&mut target_acct, block, false);
            {
                let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(a) = d.accounts.iter_mut().find(|a| a.id == id) {
                    a.status = target_acct.status.clone();
                    a.last_error = target_acct.last_error.clone();
                    a.provider_meta = target_acct.provider_meta.clone();
                    a.access_token = target_acct.access_token.clone();
                    a.expiry_timestamp = target_acct.expiry_timestamp;
                    a.last_refreshed_at = Some(Local::now().fixed_offset());
                    let _ = coord.store.save(&d);
                }
            }
            coord.bump_revision();
            if !force_switch {
                let reason_text = target_acct
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "目标账号需完成 Google 验证后方可使用".to_string());
                return (
                    StatusCode::PRECONDITION_FAILED,
                    Json(json!({
                        "message": format!("切号已保护中止（未关闭当前窗口）：{reason_text}"),
                        "verifyRequired": target_acct.status.eq_ignore_ascii_case("verify_required"),
                        "regionBlocked": target_acct.status.eq_ignore_ascii_case("region_blocked"),
                        "accountId": id,
                        "status": target_acct.status,
                    })),
                );
            }
            steps.push(json!({
                "step": "verify_preflight",
                "ok": false,
                "detail": "目标账号存在待验证/受限提示，已按用户确认强制切入"
            }));
        }
        AgyCloudCodeProbeOutcome::Unavailable(probe_err) => {
            // 若刷新 Token 与 Cloud Code 预检双双网络不通，说明目标代理链路当前处于死节点/离线状态，
            // 禁止在未强切时盲目关窗重启进入 Fail-Close 全程断网死胡同。
            if let Some(ref net_err) = refresh_network_err {
                if !force_switch {
                    let msg = if has_explicit_acct_node {
                        format!(
                            "该账号绑定的专属线路「{}」当前离线或无法直连（{net_err}；{probe_err}），已中止切号保护账号防串 IP；请先检查节点状态或为其配置前置中转后再试",
                            landing.name
                        )
                    } else {
                        format!(
                            "目标出口线路「{}」当前无法连接（{net_err}；{probe_err}），切号已保护中止以免重启后断网；请先在「独立线路池」切换可用节点或为该家宽节点配置前置中转后再试",
                            landing.name
                        )
                    };
                    return err_json(StatusCode::BAD_GATEWAY, msg);
                }
                steps.push(json!({
                    "step": "verify_preflight",
                    "ok": false,
                    "detail": format!("目标出口「{}」当前不可达（{probe_err}），已按用户强制切入", landing.name)
                }));
            }
        }
    }

    // Step 3: 备份当前本机在用凭据快照（仅当该账号在池中确实未收录时归档，严格按 RT + 真实邮箱 + AT 去重防账号分裂）
    let write_keyring = coord.custom_user_home.is_none();
    let prev_local_bundle =
        read_local_antigravity_credential(coord.custom_user_home.as_deref(), write_keyring)
            .ok()
            .flatten();
    if let Some(ref prev) = prev_local_bundle {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let prev_rt = prev.refresh_token.trim();
        let prev_at = prev.access_token.trim();
        let prev_email_and_name = prev
            .email
            .clone()
            .filter(|e| !is_placeholder_agy_email(e))
            .map(|e| (e, None))
            .or_else(|| {
                prev.id_token
                    .as_deref()
                    .and_then(decode_jwt_email_unverified)
                    .filter(|(e, _)| !is_placeholder_agy_email(e))
            });
        let prev_real_email = prev_email_and_name.as_ref().map(|(e, _)| e.as_str());

        let same_as_target = (!prev_rt.is_empty()
            && (prev_rt == rt.as_str()
                || prev_rt == fresh_bundle.refresh_token.as_str()))
            || prev_real_email.is_some_and(|em| {
                !is_placeholder_agy_email(&target_acct.email)
                    && em.eq_ignore_ascii_case(&target_acct.email)
            });

        let already_saved_idx = d.accounts.iter().position(|a| {
            if !a.platform.eq_ignore_ascii_case("antigravity") {
                return false;
            }
            if !prev_rt.is_empty()
                && a.refresh_token.as_deref().map(str::trim) == Some(prev_rt)
            {
                return true;
            }
            if let Some(em) = prev_real_email {
                if !is_placeholder_agy_email(&a.email) && a.email.eq_ignore_ascii_case(em) {
                    return true;
                }
            }
            if !prev_at.is_empty() && a.access_token.as_deref().map(str::trim) == Some(prev_at) {
                return true;
            }
            false
        });

        if !same_as_target && already_saved_idx.is_none() && !prev_rt.is_empty() {
            let current_seat_node = d
                .seats
                .iter()
                .find(|s| s.id.eq_ignore_ascii_case("agy"))
                .and_then(|s| s.bound_node_id.clone());
            let (em, name) = prev_email_and_name
                .unwrap_or_else(|| (format!("backup-{}@antigravity.local", new_short_hex(5)), None));
            let backup_acct = ManagedAccount {
                id: format!("acct_{}", new_short_hex(8)),
                platform: "antigravity".to_string(),
                email: em,
                display_name: name,
                label: Some("切号前自动备份原号".to_string()),
                source: "local".to_string(),
                refresh_token: Some(prev_rt.to_string()),
                access_token: if prev_at.is_empty() {
                    None
                } else {
                    Some(prev_at.to_string())
                },
                id_token: prev.id_token.clone(),
                expiry_timestamp: prev.expiry_timestamp,
                bound_node_id: current_seat_node,
                status: "valid".to_string(),
                ..ManagedAccount::default()
            };
            let _ = upsert_account_locked(&mut d.accounts, backup_acct);
            let _ = deduplicate_accounts_locked(&mut d.accounts);
            let _ = coord.store.save(&d);
        }
    }

    // Step 4: 同步切换 agy 席位绑定线路并确保独立端口已启用
    let launch_seat_opt = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(a) = d.accounts.iter_mut().find(|a| a.id == id) {
            if target_acct.refresh_token.is_some() {
                a.refresh_token = target_acct.refresh_token.clone();
            }
            a.access_token = target_acct.access_token.clone();
            a.id_token = target_acct.id_token.clone();
            a.expiry_timestamp = target_acct.expiry_timestamp;
            a.status = target_acct.status.clone();
            a.last_error = if target_acct.status.eq_ignore_ascii_case("valid") {
                None
            } else {
                target_acct.last_error.clone()
            };
            a.provider_meta = target_acct.provider_meta.clone();
            if target_acct.plan_tier.is_some() {
                a.plan_tier = target_acct.plan_tier.clone();
            }
            if target_acct.quota.is_some() {
                a.quota = target_acct.quota.clone();
            }
            a.last_refreshed_at = target_acct.last_refreshed_at;
            a.last_switched_at = Some(Local::now().fixed_offset());
        }
        if reset_usage_anchor {
            let mut rule = d
                .quota_settings
                .get_seat_rule("agy")
                .cloned()
                .unwrap_or_else(SeatQuotaRule::default);
            rule.reset_since = Some(utc_now_fixed());
            d.quota_settings.set_seat_rule("agy", rule);
        }
        let mut seat_clone = None;
        if let Some(seat) = d.seats.iter_mut().find(|s| s.id.eq_ignore_ascii_case("agy")) {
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
            if auto_restart && !seat.enabled {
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

    // Step 5: 若开启自动重启，先优雅关闭旧 Antigravity + 同目录伴生 daemon
    if auto_restart {
        let (_, closed_cnt, close_msg) = coord.takeover_service.close_antigravity_gracefully().await;
        steps.push(json!({ "step": "close", "ok": true, "detail": format!("{close_msg} ({closed_cnt})") }));
    }

    // Step 6: 原子写入系统凭据 + jetski-standalone-oauth-token (+ CLI / 1.x state.vscdb)，失败自动回滚
    let written_targets = match write_local_antigravity_credential(
        &fresh_bundle,
        coord.custom_user_home.as_deref(),
        write_keyring,
    ) {
        Ok(targets) => {
            steps.push(json!({ "step": "write", "ok": true, "detail": format!("已原子写入：{}", targets.join(" + ")) }));
            targets
        }
        Err(write_err) => {
            if let Some(ref prev) = prev_local_bundle {
                let _ = write_local_antigravity_credential(
                    prev,
                    coord.custom_user_home.as_deref(),
                    write_keyring,
                );
            }
            return err_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("写入新账号凭据失败（已自动回滚旧凭据）：{write_err}"),
            );
        }
    };

    // Step 7: 自动携带 :17893 代理与 WebRTC 防护参数拉起 Antigravity
    let mut launch_msg = "仅切换了登录凭据（未自动重启）".to_string();
    let mut launched = false;
    if auto_restart {
        if let Some(ref seat) = launch_seat_opt {
            let exit_tz = if iso.align_exit_timezone_on_launch {
                landing.purity.as_ref().and_then(|p| p.exit_timezone.as_deref())
            } else {
                None
            };
            let (ok, msg) = coord.takeover_service.launch_with_proxy(
                seat,
                None,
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
            "已完成 Antigravity 切号至 {}（出口={} · 重启拉起={}）",
            target_acct.email, landing.name, auto_restart
        ),
    );

    let summary = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        coord.build_account_pool_summary(&d)
    };
    let base_message = if auto_restart {
        launch_msg
    } else {
        format!("已切换至 {}，请手动重启 Antigravity 生效", target_acct.email)
    };
    let final_message = if let Some(ref old_name) = auto_failover_from_name {
        format!(
            "⚠ 原席位线路「{old_name}」连接超时离线，已自动切换至在线线路「{}」；{base_message}",
            landing.name
        )
    } else {
        base_message
    };
    let warning_msg = auto_failover_from_name
        .as_ref()
        .map(|old_name| {
            format!(
                "原席位线路「{old_name}」处于离线状态，已自动容灾切换至「{}」",
                landing.name
            )
        })
        .or_else(|| {
            refresh_network_err.as_ref().map(|e| {
                format!("出口线路「{}」刷新 Token 时出现波动（{e}），已复用仍有效的本地令牌", landing.name)
            })
        });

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
        "accounts": summary.accounts,
    }))
}

// ==================== 10. Google OAuth 2.0 双栈环回授权流程（对标 cockpit-tools） ====================

const OAUTH_CALLBACK_PATH: &str = "/oauth-callback";
const OAUTH_MAX_HTTP_REQUEST_BYTES: usize = 32 * 1024;
const OAUTH_REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(5);
const OAUTH_FLOW_WAIT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

struct OAuthDualStackListeners {
    ipv4: Option<TcpListener>,
    ipv6: Option<TcpListener>,
    port: u16,
    redirect_uri: String,
}

async fn bind_oauth_dual_stack_loopback() -> Result<OAuthDualStackListeners, String> {
    // 对标 cockpit-tools：先绑 [::1]:0 再尝试同端口 127.0.0.1（若无 IPv6 则反过来），
    // Windows 下统一开启 SO_EXCLUSIVEADDRUSE 防本地端口抢注；
    // 仅当双栈均成功绑定时才对外宣告 localhost，单栈机器明确使用 127.0.0.1 或 [::1] 防浏览器连到未监听地址族。
    let (first, first_is_v6) = match crate::server::bind_exclusive_loopback_v6(0) {
        Ok(l) => (l, true),
        Err(_) => (
            crate::server::bind_exclusive_loopback(0)
                .map_err(|e| format!("绑定本地 OAuth 环回监听失败: {e}"))?,
            false,
        ),
    };
    let port = first
        .local_addr()
        .map_err(|e| format!("读取本地 OAuth 端口失败: {e}"))?
        .port();
    let other = if first_is_v6 {
        crate::server::bind_exclusive_loopback(port).ok()
    } else {
        crate::server::bind_exclusive_loopback_v6(port).ok()
    };
    let (ipv4, ipv6) = if first_is_v6 {
        (other, Some(first))
    } else {
        (Some(first), other)
    };
    let host = match (ipv4.is_some(), ipv6.is_some()) {
        (true, true) => "localhost",
        (true, false) => "127.0.0.1",
        (false, true) => "[::1]",
        (false, false) => return Err("无法绑定本地 OAuth 环回端口".to_string()),
    };
    Ok(OAuthDualStackListeners {
        ipv4,
        ipv6,
        port,
        redirect_uri: format!("http://{host}:{port}{OAUTH_CALLBACK_PATH}"),
    })
}

fn mark_oauth_session_error(coord: &HubCoordinator, session_id: &str, err_msg: &str) {
    let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rec) = sessions.get_mut(session_id) {
        if rec.status != "completed" && rec.status != "cancelled" {
            rec.status = "error".to_string();
            rec.message = Some(err_msg.to_string());
            rec.cancel_token.cancel();
        }
    }
}

async fn complete_oauth_exchange(
    coord: Arc<HubCoordinator>,
    session_id: String,
    code: String,
    provided_state: Option<String>,
) -> Result<aph_core::AccountPublicDto, String> {
    let (oauth_client_id, redirect_uri, bound_node_id, label) = {
        let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rec) = sessions.get_mut(&session_id) else {
            return Err("OAuth 授权会话不存在或已过期".to_string());
        };
        if rec.status == "cancelled" {
            return Err("该 OAuth 授权会话已取消".to_string());
        }
        if rec.status == "completed" {
            if let Some(acct) = rec.account.clone() {
                return Ok(acct);
            }
        }
        if rec.status == "exchanging" {
            return Err("OAuth 回调正在换码处理中，请稍候勿重复提交".to_string());
        }
        if let Some(ref st) = provided_state {
            if st != &rec.state_token {
                rec.status = "error".to_string();
                rec.message = Some("CSRF state 校验不匹配，已拦截异常回调".to_string());
                rec.cancel_token.cancel();
                return Err("CSRF state 校验失败，请重新发起授权".to_string());
            }
        }
        rec.status = "exchanging".to_string();
        rec.message = Some("已收到 Google 回调，正在经选定独立出口线路换取 Refresh Token...".to_string());
        (
            rec.oauth_client_id.clone(),
            rec.redirect_uri.clone(),
            rec.bound_node_id.clone(),
            rec.label.clone(),
        )
    };

    let res = complete_oauth_exchange_inner(
        Arc::clone(&coord),
        &oauth_client_id,
        &redirect_uri,
        bound_node_id,
        label,
        &code,
    )
    .await;

    match res {
        Ok((dto, landing_name)) => {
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
                format!("Google OAuth 授权入库成功：{}（出口={landing_name}）", dto.email),
            );
            Ok(dto)
        }
        Err(e) => {
            mark_oauth_session_error(&coord, &session_id, &e);
            HubEventLogger::default_logger().warn(
                "ACCOUNT",
                format!("Google OAuth 授权换码失败：{e}"),
            );
            Err(e)
        }
    }
}

async fn complete_oauth_exchange_inner(
    coord: Arc<HubCoordinator>,
    preferred_client_id: &str,
    redirect_uri: &str,
    bound_node_id: Option<String>,
    label: Option<String>,
    code: &str,
) -> Result<(aph_core::AccountPublicDto, String), String> {
    let mut oauth_candidates = resolve_oauth_candidates(&coord).map_err(|e| e.to_string())?;
    if !preferred_client_id.trim().is_empty() {
        // 确保与 auth_url 相同的 client_id 始终排在最前面
        oauth_candidates.sort_by_key(|c| c.client_id != preferred_client_id);
    }
    let (landing, relay, iso) = resolve_account_route(&coord, bound_node_id.as_deref())?;

    let (tok, oauth_cfg) = exchange_code_auto_match(
        &coord,
        relay.as_ref(),
        &landing,
        &iso,
        &oauth_candidates,
        code,
        redirect_uri,
    )
    .await
    .map_err(|e| e.to_string())?;

    let Some(rt) = tok.refresh_token.filter(|s| !s.trim().is_empty()) else {
        return Err(
            "Google 未返回 Refresh Token（可能此前已授权过，请在 Google 账号安全中心撤销旧授权后重试，确保 prompt=consent 生效）"
                .to_string(),
        );
    };

    let jwt_hint = tok.id_token.as_deref().and_then(decode_jwt_email_unverified);
    let ui = fetch_google_userinfo(
        &coord.connector,
        relay.as_ref(),
        &landing,
        &iso,
        &oauth_cfg,
        &tok.access_token,
    )
    .await
    .ok();
    let email = ui
        .as_ref()
        .map(|u| u.email.clone())
        .or_else(|| jwt_hint.as_ref().map(|(e, _)| e.clone()))
        .ok_or_else(|| "无法从 Google OAuth 响应中解析账号邮箱".to_string())?;
    let display_name = ui
        .and_then(|u| u.display_name)
        .or_else(|| jwt_hint.and_then(|(_, n)| n));

    let probe_outcome = probe_agy_cloudcode_outcome(
        &coord,
        relay.as_ref(),
        &landing,
        &iso,
        Some(&tok.access_token),
    )
    .await;

    let mut incoming = ManagedAccount {
        id: format!("acct_{}", new_short_hex(8)),
        platform: "antigravity".to_string(),
        email: email.clone(),
        display_name,
        label,
        source: "oauth".to_string(),
        plan_tier: None,
        quota: None,
        refresh_token: Some(rt),
        access_token: Some(tok.access_token),
        id_token: tok.id_token,
        expiry_timestamp: Utc::now().timestamp() + tok.expires_in,
        bound_node_id,
        status: "valid".to_string(),
        last_refreshed_at: Some(Local::now().fixed_offset()),
        ..ManagedAccount::default()
    };
    apply_cloudcode_probe_to_account(&mut incoming, probe_outcome, false);

    let dto = {
        let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let saved = upsert_account_locked(&mut d.accounts, incoming);
        let _ = coord.store.save(&d);
        let (ae, art) = coord.read_cached_local_active_hints();
        saved.to_public_dto(ae.as_deref(), art.as_deref())
    };
    Ok((dto, landing.name))
}

pub(crate) fn html_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) fn extract_raw_http_accept_language(raw_req: &str) -> Option<&str> {
    for line in raw_req.lines().skip(1) {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("accept-language") {
                return Some(v.trim());
            }
        }
    }
    None
}

pub(crate) fn oauth_html_page(
    locale: &str,
    ok: bool,
    title: &str,
    detail: &str,
    auto_close: bool,
) -> String {
    let icon = if ok { "✅" } else { "❌" };
    let color = if ok { "#4ade80" } else { "#f87171" };
    let html_lang = match locale {
        "zh-CN" => "zh-CN",
        "ru" => "ru",
        _ => "en",
    };
    let safe_title = html_escape(title);
    let safe_detail = html_escape(detail);
    let script = if auto_close {
        "<script>setTimeout(function(){window.close();},1800);</script>"
    } else {
        ""
    };
    let html = format!(
        "<!doctype html><html lang='{html_lang}'><head><meta charset='utf-8'><title>Agent Proxy Hub OAuth</title>\
         <style>body{{font-family:system-ui,-apple-system,sans-serif;background:#0d1117;color:#f1f4fa;display:grid;place-items:center;min-height:100vh;margin:0;}}\
         .box{{background:#161b22;border:1px solid rgba(108,120,255,.35);border-radius:14px;padding:28px 34px;max-width:460px;text-align:center;line-height:1.6;}}\
         h2{{color:{color};margin:0 0 10px;font-size:20px;}}p{{margin:0;color:#cbd5e1;font-size:14px;}}</style></head>\
         <body><div class='box'><h2>{icon} {safe_title}</h2><p>{safe_detail}</p>{script}</div></body></html>"
    );
    format!(
        "HTTP/1.1 {} {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        if ok { 200 } else { 400 },
        if ok { "OK" } else { "Bad Request" },
        html.len(),
        html
    )
}

pub(crate) fn oauth_localized_copy(locale: &str, kind: &str) -> (&'static str, &'static str) {
    match (locale, kind) {
        ("ru", "read_err") => (
            "Ошибка чтения колбэка",
            "Вернитесь в Agent Proxy Hub и повторите попытку.",
        ),
        ("en", "read_err") => (
            "Failed to Read Callback",
            "Please return to Agent Proxy Hub and try again.",
        ),
        (_, "read_err") => ("回调读取失败", "请返回 Agent Proxy Hub 重试。"),

        ("ru", "csrf_err") => (
            "Ошибка проверки CSRF State",
            "Состояние авторизации не совпадает. Вернитесь в Agent Proxy Hub и начните заново.",
        ),
        ("en", "csrf_err") => (
            "CSRF State Verification Failed",
            "Authorization state mismatch. Please return to Agent Proxy Hub and start again.",
        ),
        (_, "csrf_err") => (
            "CSRF State 校验失败",
            "授权状态不匹配，请返回 Agent Proxy Hub 重新发起授权。",
        ),

        ("ru", "ok_agy") => (
            "Авторизация получена",
            "Вы можете закрыть эту вкладку и вернуться в Agent Proxy Hub — аккаунт сохраняется по выделенному маршруту.",
        ),
        ("en", "ok_agy") => (
            "Authorization Received",
            "You can close this window and return to Agent Proxy Hub. Your credentials are being encrypted and saved via the dedicated route.",
        ),
        (_, "ok_agy") => (
            "授权回调已接收",
            "您可以关闭此窗口返回 Agent Proxy Hub，应用正在经由专属线路完成加密入库。",
        ),

        ("ru", "ok_generic") => (
            "Авторизация выполнена!",
            "Вы можете закрыть это окно и вернуться в Agent Proxy Hub.",
        ),
        ("en", "ok_generic") => (
            "Authorization Successful!",
            "You can close this window and return to Agent Proxy Hub.",
        ),
        (_, "ok_generic") => ("授权成功！", "您可以关闭此窗口返回 Agent Proxy Hub。"),

        ("ru", "incomplete") => ("Авторизация не завершена", ""),
        ("en", "incomplete") => ("Authorization Incomplete", ""),
        _ => ("授权未完成", ""),
    }
}

async fn read_oauth_http_request(stream: &mut tokio::net::TcpStream) -> Result<Option<String>, String> {
    let mut buffer = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    loop {
        let n = tokio::time::timeout(OAUTH_REQUEST_READ_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| "读取 OAuth 回调请求超时".to_string())?
            .map_err(|e| format!("读取 OAuth 回调请求失败: {e}"))?;
        if n == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..n]);
        if buffer.windows(4).any(|w| w == b"\r\n\r\n") || buffer.len() >= OAUTH_MAX_HTTP_REQUEST_BYTES {
            break;
        }
    }
    if buffer.is_empty() {
        // 浏览器 speculative preconnect 空连接，直接忽略继续监听
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(&buffer).into_owned()))
}

/// 处理单条环回连接（对标 cockpit-tools oauth_server.rs）：
/// - 空连接 / OPTIONS / 非回调路径（如 /favicon.ico）返回 None 继续监听
/// - 校验通过后**立即**向浏览器返回成功页并关闭连接，避免浏览器等待换码超时挂起
async fn handle_single_oauth_http_conn(
    mut stream: tokio::net::TcpStream,
    port: u16,
    expected_state: &str,
    pref_lang: &str,
) -> Option<Result<(String, Option<String>), String>> {
    let raw_req = match read_oauth_http_request(&mut stream).await {
        Ok(Some(r)) => r,
        Ok(None) => return None,
        Err(err) => {
            let locale = aph_core::resolve_ui_locale(pref_lang, None);
            let (title, detail) = oauth_localized_copy(locale, "read_err");
            let resp = oauth_html_page(locale, false, title, detail, false);
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            return Some(Err(err));
        }
    };

    let accept_lang = extract_raw_http_accept_language(&raw_req);
    let locale = aph_core::resolve_ui_locale(pref_lang, accept_lang);

    let req_line = raw_req.lines().next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");

    if method.eq_ignore_ascii_case("OPTIONS") {
        let resp = "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.flush().await;
        return None;
    }

    let full_url = if target.starts_with("http://") || target.starts_with("https://") {
        target.to_string()
    } else {
        format!("http://localhost:{port}{target}")
    };
    let parsed_path = url::Url::parse(&full_url)
        .map(|u| u.path().to_string())
        .unwrap_or_default();
    if parsed_path != OAUTH_CALLBACK_PATH {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 9\r\nConnection: close\r\n\r\nNot Found")
            .await;
        let _ = stream.flush().await;
        return None;
    }

    match parse_manual_oauth_callback(&full_url) {
        Ok((code, state)) => {
            if state.as_deref() != Some(expected_state) {
                let (title, detail) = oauth_localized_copy(locale, "csrf_err");
                let resp = oauth_html_page(locale, false, title, detail, false);
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.flush().await;
                return Some(Err("CSRF state 校验失败，请重新发起授权".to_string()));
            }
            let (title, detail) = oauth_localized_copy(locale, "ok_agy");
            let resp = oauth_html_page(locale, true, title, detail, true);
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            Some(Ok((code, state)))
        }
        Err(e) => {
            let (title, _) = oauth_localized_copy(locale, "incomplete");
            let resp = oauth_html_page(locale, false, title, &e, false);
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            Some(Err(e))
        }
    }
}

async fn accept_optional_listener(
    listener: &Option<TcpListener>,
) -> std::io::Result<(tokio::net::TcpStream, SocketAddr)> {
    match listener {
        Some(l) => l.accept().await,
        None => std::future::pending().await,
    }
}

/// 启动本地双栈 OAuth 环回监听会话并返回 `(session_id, auth_url, redirect_uri)`
/// 供常规 OAuth 授权与「专线隔离沙箱浏览器重授权」共用；可选附带 `login_hint_email` 预填 Google 登录邮箱
pub(crate) async fn start_agy_oauth_session_internal(
    coord: Arc<HubCoordinator>,
    bound_node_id: Option<String>,
    label: Option<String>,
    login_hint_email: Option<&str>,
) -> Result<(String, String, String), String> {
    let oauth_cfg = resolve_oauth_cfg(&coord).map_err(|e| e.to_string())?;
    let listeners = bind_oauth_dual_stack_loopback().await?;
    let redirect_uri = listeners.redirect_uri.clone();
    let listen_port = listeners.port;

    let session_id = format!("oauth_{}", new_short_hex(12));
    // 32 字节（64 位十六进制）高熵随机 CSRF state
    let state_token = format!("{}{}", new_short_hex(32), new_short_hex(32));
    let mut auth_url =
        build_google_oauth_authorize_url(&oauth_cfg.client_id, &redirect_uri, &state_token)?;
    if let Some(hint) = login_hint_email
        .map(str::trim)
        .filter(|e| !e.is_empty() && !is_placeholder_agy_email(e))
    {
        if let Ok(mut parsed) = url::Url::parse(&auth_url) {
            parsed.query_pairs_mut().append_pair("login_hint", hint);
            auth_url = parsed.to_string();
        }
    }

    let cancel_token = CancellationToken::new();
    let rec = OAuthSessionRecord {
        session_id: session_id.clone(),
        platform: "antigravity".to_string(),
        state_token: state_token.clone(),
        oauth_client_id: oauth_cfg.client_id.clone(),
        redirect_uri: redirect_uri.clone(),
        auth_url: auth_url.clone(),
        code_verifier: None,
        user_code: None,
        verification_url: None,
        device_auth_id: None,
        bound_node_id: bound_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        label: label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        status: "pending".to_string(),
        message: Some("本地一次性环回监听已就绪（10 分钟内有效），等待 Google 授权回调...".to_string()),
        account: None,
        cancel_token: cancel_token.clone(),
        created_at: Instant::now(),
    };

    {
        let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
        for prev in sessions.values_mut() {
            if prev.status == "pending" {
                prev.status = "cancelled".to_string();
                prev.message = Some("已被新的 OAuth 授权会话替代".to_string());
                prev.cancel_token.cancel();
            }
        }
        sessions.retain(|_, v| v.created_at.elapsed() < Duration::from_secs(900));
        sessions.insert(session_id.clone(), rec);
    }

    let bg_coord = Arc::clone(&coord);
    let bg_sid = session_id.clone();
    let bg_state = state_token.clone();
    let bg_ct = cancel_token.clone();
    tokio::spawn(async move {
        let timeout = tokio::time::sleep(OAUTH_FLOW_WAIT_TIMEOUT);
        tokio::pin!(timeout);
        loop {
            let accept_res = tokio::select! {
                _ = bg_ct.cancelled() => break,
                _ = bg_coord.shutdown_token.cancelled() => break,
                _ = &mut timeout => {
                    mark_oauth_session_error(&bg_coord, &bg_sid, "OAuth 授权监听已超时（10 分钟），请重新发起");
                    break;
                }
                res = accept_optional_listener(&listeners.ipv4) => res,
                res = accept_optional_listener(&listeners.ipv6) => res,
            };
            let stream = match accept_res {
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
                out = handle_single_oauth_http_conn(stream, listen_port, &bg_state, &pref_lang) => out,
            };
            if let Some(outcome) = handled {
                drop(listeners);
                match outcome {
                    Ok((code, state)) => {
                        let _ = complete_oauth_exchange(
                            Arc::clone(&bg_coord),
                            bg_sid.clone(),
                            code,
                            state,
                        )
                        .await;
                    }
                    Err(e) => {
                        mark_oauth_session_error(&bg_coord, &bg_sid, &e);
                    }
                }
                break;
            }
        }
    });

    Ok((session_id, auth_url, redirect_uri))
}

pub async fn api_oauth_start(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<AccountOAuthStartRequest>,
) -> ApiResult {
    let (session_id, auth_url, redirect_uri) = match start_agy_oauth_session_internal(
        Arc::clone(&coord),
        req.bound_node_id.clone(),
        req.label.clone(),
        None,
    )
    .await
    {
        Ok(res) => res,
        Err(e) => {
            let status = if e.contains("OAuth") || e.contains("Client") {
                StatusCode::PRECONDITION_REQUIRED
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            return err_json(status, e);
        }
    };

    let browser_err = if req.open_browser.unwrap_or(false) {
        open_url_in_default_browser(&auth_url).err()
    } else {
        None
    };
    let initial_msg = if let Some(ref e) = browser_err {
        format!("自动唤起浏览器失败（{e}），请点击「复制授权链接」手动在浏览器打开。")
    } else if req.open_browser.unwrap_or(false) {
        "已唤起默认浏览器，等待 Google 回调中（10 分钟内有效）...".to_string()
    } else {
        "本地一次性环回监听已就绪（10 分钟内有效），请打开或复制授权链接。".to_string()
    };
    if let Ok(mut sessions) = coord.oauth_sessions.lock() {
        if let Some(rec) = sessions.get_mut(&session_id) {
            rec.message = Some(initial_msg.clone());
        }
    }

    ok_json(json!({
        "sessionId": session_id,
        "authUrl": auth_url,
        "redirectUri": redirect_uri,
        "status": "pending",
        "message": initial_msg,
    }))
}

pub async fn api_oauth_status(
    State(coord): State<Arc<HubCoordinator>>,
    Query(q): Query<OAuthStatusQuery>,
) -> ApiResult {
    let sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = sessions.get(&q.session_id) else {
        return err_json(StatusCode::NOT_FOUND, "未找到该 OAuth 会话");
    };
    ok_json(json!({
        "sessionId": rec.session_id,
        "status": rec.status,
        "message": rec.message,
        "redirectUri": rec.redirect_uri,
        "account": rec.account,
    }))
}

pub async fn api_oauth_manual_callback(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<AccountOAuthManualCallbackRequest>,
) -> ApiResult {
    let (code, state) = match parse_manual_oauth_callback(&req.callback_input) {
        Ok(v) => v,
        Err(e) => return err_json(StatusCode::BAD_REQUEST, e),
    };
    match complete_oauth_exchange(coord, req.session_id, code, state).await {
        Ok(acct) => ok_json(json!({ "ok": true, "account": acct })),
        Err(e) => err_json(StatusCode::BAD_REQUEST, e),
    }
}

pub async fn api_oauth_cancel(
    State(coord): State<Arc<HubCoordinator>>,
    Json(req): Json<AccountOAuthCancelRequest>,
) -> ApiResult {
    let mut sessions = coord.oauth_sessions.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rec) = sessions.get_mut(&req.session_id) {
        rec.status = "cancelled".to_string();
        rec.message = Some("已取消本次 OAuth 授权监听".to_string());
        rec.cancel_token.cancel();
    }
    ok_json(json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::{
        deduplicate_accounts_locked, resolve_account_refresh_wait_secs,
        select_unique_active_account_id,
    };
    use aph_core::{AccountQuotaSnapshot, HubUiPreferences, ManagedAccount};

    #[test]
    fn resolve_refresh_wait_covers_active_standby_and_all_modes() {
        // 默认配置：激活号 5m，支持 1m / 2m 快捷档位；非使用中号不走常规轮询（仅 7 天保活）
        assert_eq!(resolve_account_refresh_wait_secs(true, 1, false, 0), Some(60));
        assert_eq!(resolve_account_refresh_wait_secs(true, 2, false, 0), Some(120));
        assert_eq!(resolve_account_refresh_wait_secs(true, 5, false, 0), Some(300));
        assert_eq!(resolve_account_refresh_wait_secs(false, 5, false, 0), None);

        // 非使用中号配置独立低频周期（例如 60 分钟 / 360 分钟）
        assert_eq!(resolve_account_refresh_wait_secs(true, 5, false, 60), Some(300));
        assert_eq!(resolve_account_refresh_wait_secs(false, 5, false, 60), Some(3600));
        assert_eq!(resolve_account_refresh_wait_secs(false, 5, false, 360), Some(21600));

        // 即使关闭激活号自动刷新，显式设置的非使用中号独立低频周期仍独立生效
        assert_eq!(resolve_account_refresh_wait_secs(true, 0, false, 60), None);
        assert_eq!(resolve_account_refresh_wait_secs(false, 0, false, 60), Some(3600));

        // 开启「与当前使用中账号同频」时跟随激活号周期
        assert_eq!(resolve_account_refresh_wait_secs(false, 10, true, 360), Some(600));
        assert_eq!(resolve_account_refresh_wait_secs(false, 0, true, 360), None);

        // 边界值钳位：非使用中号最短 5 分钟、最长 7 天（10080 分钟）
        assert_eq!(resolve_account_refresh_wait_secs(false, 5, false, 1), Some(300));
        assert_eq!(resolve_account_refresh_wait_secs(false, 5, false, 99999), Some(10080 * 60));
    }

    #[test]
    fn preferences_default_and_clamp_inactive_refresh_minutes() {
        let parsed: HubUiPreferences = serde_json::from_str("{}").expect("empty json should parse");
        assert_eq!(parsed.account_quota_refresh_minutes, 5);
        assert!(parsed.account_quota_smart_realtime);
        assert!(!parsed.account_quota_refresh_all);
        assert_eq!(parsed.inactive_account_quota_refresh_minutes, 0);

        let mut custom = parsed;
        custom.inactive_account_quota_refresh_minutes = 20000;
        assert_eq!(custom.to_redacted_copy().inactive_account_quota_refresh_minutes, 10080);

        custom.inactive_account_quota_refresh_minutes = -10;
        assert_eq!(custom.to_redacted_copy().inactive_account_quota_refresh_minutes, 0);

        // 当关闭自动刷新（0 分钟）时，智能准实时状态自动规范化为 false
        custom.account_quota_refresh_minutes = 0;
        custom.account_quota_smart_realtime = true;
        assert!(!custom.to_redacted_copy().account_quota_smart_realtime);
    }

    #[test]
    fn deduplicate_accounts_merges_auto_backup_clone_into_oauth_primary() {
        let split_clone = ManagedAccount {
            id: "acct_split".to_string(),
            platform: "antigravity".to_string(),
            email: "mdtest@gmail.com".to_string(),
            label: Some("切号前自动备份原号".to_string()),
            source: "local".to_string(),
            refresh_token: Some("1//0gLocalCloneRT".to_string()),
            access_token: Some("ya29.stale".to_string()),
            expiry_timestamp: 1000,
            bound_node_id: None,
            status: "valid".to_string(),
            last_error: Some("读取 OAuth 响应失败: cannot decrypt peer's message".to_string()),
            totp_secret: Some("JBSWY3DPEHPK3PXP".to_string()),
            ..ManagedAccount::default()
        };
        let oauth_primary = ManagedAccount {
            id: "acct_oauth".to_string(),
            platform: "antigravity".to_string(),
            email: "MDTEST@gmail.com".to_string(),
            label: Some("主力号".to_string()),
            source: "oauth".to_string(),
            plan_tier: Some("PRO".to_string()),
            quota: Some(AccountQuotaSnapshot {
                plan_tier: Some("PRO".to_string()),
                plan_label: Some("Google AI Pro".to_string()),
                subscription_expires_at: None,
                buckets: vec![],
                fetched_at: None,
                source: "cloudcode_summary".to_string(),
                error: None,
            }),
            refresh_token: Some("1//0gOAuthPrimaryRT".to_string()),
            access_token: Some("ya29.fresh".to_string()),
            expiry_timestamp: 5000,
            bound_node_id: Some("node-jp-01".to_string()),
            status: "valid".to_string(),
            ..ManagedAccount::default()
        };

        // 即使分裂副本排在前面，也必须保留健康的 OAuth 主号并吸收副本里独有的 2FA 凭据
        let mut list = vec![split_clone, oauth_primary];
        let merged = deduplicate_accounts_locked(&mut list);
        assert_eq!(merged, 1);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "acct_oauth");
        assert_eq!(list[0].source, "oauth");
        assert_eq!(list[0].bound_node_id.as_deref(), Some("node-jp-01"));
        assert_eq!(list[0].refresh_token.as_deref(), Some("1//0gOAuthPrimaryRT"));
        assert_eq!(list[0].totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));
        assert!(list[0].last_error.is_none());
    }

    #[test]
    fn deduplicate_accounts_preserves_multi_region_and_api_key_accounts() {
        let mut trae_intl = ManagedAccount {
            id: "t1".to_string(),
            platform: "trae".to_string(),
            email: "dev@example.com".to_string(),
            ..ManagedAccount::default()
        };
        trae_intl.provider_meta.insert("region_edition".to_string(), "intl".to_string());
        let mut trae_cn = ManagedAccount {
            id: "t2".to_string(),
            platform: "trae".to_string(),
            email: "dev@example.com".to_string(),
            ..ManagedAccount::default()
        };
        trae_cn.provider_meta.insert("region_edition".to_string(), "cn".to_string());

        let api_1 = ManagedAccount {
            id: "k1".to_string(),
            platform: "claude".to_string(),
            auth_mode: "api_key".to_string(),
            email: "shared@example.com".to_string(),
            ..ManagedAccount::default()
        };
        let api_2 = ManagedAccount {
            id: "k2".to_string(),
            platform: "claude".to_string(),
            auth_mode: "api_key".to_string(),
            email: "shared@example.com".to_string(),
            ..ManagedAccount::default()
        };

        let mut list = vec![trae_intl, trae_cn, api_1, api_2];
        assert_eq!(deduplicate_accounts_locked(&mut list), 0);
        assert_eq!(list.len(), 4);
    }

    #[test]
    fn select_unique_active_account_prefers_rt_and_returns_at_most_one() {
        let a1 = ManagedAccount {
            id: "acct_1".to_string(),
            platform: "antigravity".to_string(),
            email: "same@gmail.com".to_string(),
            source: "oauth".to_string(),
            refresh_token: Some("rt-a".to_string()),
            status: "valid".to_string(),
            ..ManagedAccount::default()
        };
        let a2 = ManagedAccount {
            id: "acct_2".to_string(),
            platform: "antigravity".to_string(),
            email: "same@gmail.com".to_string(),
            source: "local".to_string(),
            label: Some("切号前自动备份原号".to_string()),
            refresh_token: Some("rt-b".to_string()),
            status: "valid".to_string(),
            ..ManagedAccount::default()
        };

        // 精确 RT 命中优先于邮箱匹配
        assert_eq!(
            select_unique_active_account_id([&a1, &a2], Some("same@gmail.com"), Some("rt-b"), None),
            Some("acct_2".to_string())
        );
        // 无 RT 命中时按邮箱回退，且仅选中最健康主号而非双双激活
        assert_eq!(
            select_unique_active_account_id([&a2, &a1], Some("same@gmail.com"), Some("rt-other"), None),
            Some("acct_1".to_string())
        );
    }
}
