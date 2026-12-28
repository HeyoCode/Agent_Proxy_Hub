//! Phase 2 多应用账号管理引擎：三大主流 AI IDE（Cursor / GitHub Copilot / Kiro）
//! - 严格经由账号独立绑定节点（UpstreamConnector::connect_chain）执行登录轮询、Token 续期与官方配额查询
//! - 零第三方 client_secret 硬编码：
//!   * Cursor：Deep-Control PKCE 无端口轮询（cursor.com/loginDeepControl + api2.cursor.sh/auth/poll）
//!   * GitHub Copilot：公开 Device Flow（github.com/login/device/code，无需 client_secret）
//!   * Kiro：AWS Builder ID / IAM Identity Center 动态 OIDC 客户端注册（oidc.{region}.amazonaws.com/client/register）与 Kiro Social PKCE
//! - 原子凭据切换：Cursor 单 SQLite 事务清理 8 项旧缓存键、Copilot 原子写 hosts.json/apps.json + 可选独立 --user-data-dir、Kiro 成套原子写 ~/.aws/sso/cache/

use crate::agy_accounts::{http_json_over_node, OAuthError};
use crate::multi_accounts::{
    atomic_write_bytes, decode_jwt_payload_unverified, form_urlencode,
    format_reset_countdown_from_ts, generate_pkce_pair, resolve_home_dir, tone_for_remaining,
    LocalPlatformCredential,
};
use aph_core::{
    AccountQuotaBucket, AccountQuotaSnapshot, IsolationSettings, ProxyNode,
};
use aph_net::UpstreamConnector;
use chrono::{DateTime, Local, Utc};
use rand::RngCore;
use serde_json::{json, Value};
use sha1::{Digest as Sha1Digest, Sha1};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use url::Url;

pub const PLATFORM_CURSOR: &str = "cursor";
pub const PLATFORM_COPILOT: &str = "copilot";
pub const PLATFORM_KIRO: &str = "kiro";

// ==================== 公共辅助 ====================

/// 生成标准 UUID v4 字符串（零额外依赖）
pub fn generate_uuid_v4() -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3],
        b[4], b[5],
        b[6], b[7],
        b[8], b[9],
        b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

pub fn sha1_hex_lower(input: &str) -> String {
    let digest = Sha1::digest(input.as_bytes());
    let mut out = String::with_capacity(40);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn parse_rfc3339_or_unix_ts(v: &Value) -> Option<i64> {
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if let Ok(dt) = DateTime::parse_from_rfc3339(t) {
            return Some(dt.timestamp());
        }
        if let Ok(n) = t.parse::<i64>() {
            return Some(if n > 1_000_000_000_000 { n / 1000 } else { n });
        }
    }
    if let Some(n) = v.as_i64() {
        if n > 0 {
            return Some(if n > 1_000_000_000_000 { n / 1000 } else { n });
        }
    }
    None
}

// =========================================================================
// 1. CURSOR（Deep-Control PKCE / DashboardService + /api/usage / state.vscdb）
// =========================================================================

pub const CURSOR_LOGIN_DEEP_CONTROL_URL: &str = "https://cursor.com/loginDeepControl";
pub const CURSOR_AUTH_POLL_URL: &str = "https://api2.cursor.sh/auth/poll";
pub const CURSOR_DASHBOARD_BASE_URL: &str = "https://api2.cursor.sh/aiserver.v1.DashboardService";
pub const CURSOR_LEGACY_USAGE_URL: &str = "https://www.cursor.com/api/usage";

/// Cursor 3.x+ 切号前必须在同一 SQLite 事务内清理的旧订阅/账号缓存键（对标 cockpit-tools）
pub const CURSOR_STALE_AUTH_KEYS: &[&str] = &[
    "cursorAuth/accessToken",
    "cursorAuth/refreshToken",
    "cursorAuth/cachedEmail",
    "cursorAuth/authId",
    "cursorAuth/cachedTeam",
    "cursorAuth/stripeMembershipType",
    "cursorAuth/stripeSubscriptionStatus",
    "cursorAuth/stripeMembershipAuthId",
    "cursorAuth/cachedSignUpType",
];

#[derive(Debug, Clone)]
pub struct CursorDeepControlStart {
    pub uuid: String,
    pub code_verifier: String,
    pub code_challenge: String,
    pub authorize_url: String,
}

#[derive(Debug, Clone)]
pub enum CursorPollOutcome {
    Pending,
    Completed {
        access_token: String,
        refresh_token: Option<String>,
        auth_id: Option<String>,
        email: Option<String>,
        membership_type: Option<String>,
    },
    Failed(String),
}

/// 生成 Cursor Deep-Control PKCE 登录会话（零本地端口占用、零硬编码密钥）
pub fn start_cursor_deep_control_login() -> CursorDeepControlStart {
    let (code_verifier, code_challenge) = generate_pkce_pair();
    let uuid = generate_uuid_v4();
    let mut url = Url::parse(CURSOR_LOGIN_DEEP_CONTROL_URL).expect("valid cursor login url");
    url.query_pairs_mut()
        .append_pair("challenge", &code_challenge)
        .append_pair("uuid", &uuid)
        .append_pair("mode", "login");
    CursorDeepControlStart {
        uuid,
        code_verifier,
        code_challenge,
        authorize_url: url.to_string(),
    }
}

/// 经独立出口节点轮询 Cursor Deep-Control 授权结果
pub async fn poll_cursor_deep_control_login(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    uuid: &str,
    code_verifier: &str,
    poll_endpoint_override: Option<&str>,
) -> CursorPollOutcome {
    let base = poll_endpoint_override.unwrap_or(CURSOR_AUTH_POLL_URL);
    let Ok(mut url) = Url::parse(base) else {
        return CursorPollOutcome::Failed("无效的 Cursor 轮询端点".to_string());
    };
    url.query_pairs_mut()
        .append_pair("uuid", uuid)
        .append_pair("verifier", code_verifier);

    let resp = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "GET",
        url.as_str(),
        &[("User-Agent", "Cursor/1.0 (AgentProxyHub)")],
        None,
    )
    .await;

    let (status, body) = match resp {
        Ok(r) => r,
        Err(e) => return CursorPollOutcome::Failed(e.to_string()),
    };

    if status == 404 || status == 202 || status == 204 {
        return CursorPollOutcome::Pending;
    }
    if status == 429 {
        return CursorPollOutcome::Pending;
    }
    if !(200..300).contains(&status) {
        return CursorPollOutcome::Failed(format!("Cursor 轮询返回 HTTP {status}"));
    }

    let Ok(val) = serde_json::from_str::<Value>(&body) else {
        return CursorPollOutcome::Pending;
    };
    let access_token = val
        .get("accessToken")
        .or_else(|| val.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let Some(at) = access_token else {
        return CursorPollOutcome::Pending;
    };

    let refresh_token = val
        .get("refreshToken")
        .or_else(|| val.get("refresh_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut auth_id = val
        .get("authId")
        .or_else(|| val.get("auth_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut email = val
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let membership_type = val
        .get("membershipType")
        .or_else(|| val.get("stripeMembershipType"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase());

    if let Some(claims) = decode_jwt_payload_unverified(&at) {
        if auth_id.is_none() {
            auth_id = claims
                .get("sub")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        if email.is_none() {
            email = claims
                .get("email")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
    }

    CursorPollOutcome::Completed {
        access_token: at,
        refresh_token,
        auth_id,
        email,
        membership_type,
    }
}

/// 解析 Cursor DashboardService（GetCurrentPeriodUsage / GetPlanInfo / GetHardLimit）配额
pub fn parse_cursor_dashboard_quota(
    period_usage: Option<&Value>,
    plan_info: Option<&Value>,
    hard_limit: Option<&Value>,
    now_ts: i64,
) -> Option<AccountQuotaSnapshot> {
    let mut buckets: Vec<AccountQuotaBucket> = Vec::new();
    let mut plan_tier: Option<String> = None;
    let mut plan_label: Option<String> = None;

    if let Some(pi) = plan_info {
        let raw_plan = pi
            .get("planInfo")
            .and_then(|x| x.get("planName"))
            .or_else(|| pi.get("planName"))
            .or_else(|| pi.get("membershipType"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(name) = raw_plan {
            let up = name.to_ascii_uppercase();
            plan_tier = Some(if up.contains("ULTRA") {
                "ULTRA".to_string()
            } else if up.contains("PRO+") || up.contains("PRO_PLUS") || up.contains("PRO PLUS") {
                "PRO+".to_string()
            } else if up.contains("BUSINESS") || up.contains("TEAM") {
                "BUSINESS".to_string()
            } else if up.contains("ENTERPRISE") {
                "ENTERPRISE".to_string()
            } else if up.contains("PRO") {
                "PRO".to_string()
            } else if up.contains("FREE") || up.contains("HOBBY") {
                "FREE".to_string()
            } else {
                up
            });
            plan_label = Some(format!("Cursor {name}"));
        }
    }

    if let Some(pu) = period_usage {
        let reset_ts = pu
            .get("billingCycleEnd")
            .or_else(|| pu.get("billingCycleEndMs"))
            .and_then(parse_rfc3339_or_unix_ts);
        let reset_hint = reset_ts.map(|ts| format_reset_countdown_from_ts(ts, now_ts));

        // 1. 计划内包含额度（planUsage）
        if let Some(plan_u) = pu.get("planUsage").and_then(Value::as_object) {
            let total_pct_opt = plan_u
                .get("totalPercentUsed")
                .or_else(|| plan_u.get("autoPercentUsed"))
                .and_then(Value::as_f64);
            let used_cents = plan_u.get("totalSpend").and_then(Value::as_f64);
            let limit_cents = plan_u.get("limit").and_then(Value::as_f64);

            let rem_pct_opt = if let Some(used_pct) = total_pct_opt {
                Some((100.0 - used_pct.clamp(0.0, 100.0)).round() as i32)
            } else if let (Some(u), Some(l)) = (used_cents, limit_cents) {
                if l > 0.0 {
                    Some((100.0 - (u * 100.0 / l).clamp(0.0, 100.0)).round() as i32)
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(rem) = rem_pct_opt {
                let rem = rem.clamp(0, 100);
                buckets.push(AccountQuotaBucket {
                    key: "cursor:plan".to_string(),
                    label: "计划内包含额度".to_string(),
                    remaining_percent: rem,
                    reset_hint: reset_hint.clone(),
                    reset_at: reset_ts.and_then(|t| DateTime::<Utc>::from_timestamp(t, 0).map(|d| d.to_rfc3339())),
                    tone: tone_for_remaining(rem),
                    period: Some("monthly".to_string()),
                    blocked_by_weekly: false,
                });
            }
        }

        // 2. 按量消费上限（spendLimitUsage + hardLimit）
        if let Some(spend_u) = pu.get("spendLimitUsage").and_then(Value::as_object) {
            let used = spend_u
                .get("individualUsed")
                .or_else(|| spend_u.get("pooledUsed"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let limit = spend_u
                .get("individualLimit")
                .or_else(|| spend_u.get("pooledLimit"))
                .and_then(Value::as_f64)
                .or_else(|| {
                    hard_limit
                        .and_then(|h| h.get("hardLimit"))
                        .and_then(Value::as_f64)
                        .map(|dollars| dollars * 100.0)
                })
                .unwrap_or(0.0);
            if limit > 0.0 && limit < 1e9 {
                let rem = (100.0 - (used * 100.0 / limit).clamp(0.0, 100.0)).round() as i32;
                let rem = rem.clamp(0, 100);
                buckets.push(AccountQuotaBucket {
                    key: "cursor:on_demand".to_string(),
                    label: "按量消费上限".to_string(),
                    remaining_percent: rem,
                    reset_hint: Some(format!("${:.2} / ${:.2}", used / 100.0, limit / 100.0)),
                    reset_at: None,
                    tone: tone_for_remaining(rem),
                    period: Some("monthly".to_string()),
                    blocked_by_weekly: false,
                });
            }
        }
    }

    if plan_tier.is_none() && buckets.is_empty() {
        return None;
    }

    Some(AccountQuotaSnapshot {
        plan_tier,
        plan_label,
        subscription_expires_at: None,
        buckets,
        source: "cursor_dashboard".to_string(),
        fetched_at: Some(Local::now().fixed_offset()),
        error: None,
    })
}

/// 解析兼容接口 https://www.cursor.com/api/usage 的配额 JSON
pub fn parse_cursor_legacy_usage_quota(body: &str) -> Option<AccountQuotaSnapshot> {
    let val: Value = serde_json::from_str(body).ok()?;
    let obj = val.as_object()?;
    let mut buckets = Vec::new();
    for (k, v) in obj {
        let Some(entry) = v.as_object() else {
            continue;
        };
        let Some(used) = entry.get("numRequests").and_then(Value::as_f64) else {
            continue;
        };
        let max = entry
            .get("maxRequestUsage")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if max <= 0.0 {
            continue;
        }
        let rem = (100.0 - (used * 100.0 / max).clamp(0.0, 100.0)).round() as i32;
        let rem = rem.clamp(0, 100);
        let label = if k.to_ascii_lowercase().contains("gpt-4") {
            "快速高级请求".to_string()
        } else {
            k.clone()
        };
        buckets.push(AccountQuotaBucket {
            key: format!("cursor:{k}"),
            label,
            remaining_percent: rem,
            reset_hint: Some(format!("{} / {}", used.round() as i64, max.round() as i64)),
            reset_at: None,
            tone: tone_for_remaining(rem),
            period: Some("monthly".to_string()),
            blocked_by_weekly: false,
        });
    }
    if buckets.is_empty() {
        return None;
    }
    buckets.truncate(2);
    Some(AccountQuotaSnapshot {
        plan_tier: None,
        plan_label: Some("Cursor Usage".to_string()),
        subscription_expires_at: None,
        buckets,
        source: "cursor_usage".to_string(),
        fetched_at: Some(Local::now().fixed_offset()),
        error: None,
    })
}

/// 经独立出口拉取 Cursor 官方配额（优先 DashboardService，回退 /api/usage；429 向上透传触发退避）
pub async fn fetch_cursor_plan_and_quota(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    access_token: &str,
    dashboard_base_override: Option<&str>,
    legacy_usage_override: Option<&str>,
) -> Result<Option<AccountQuotaSnapshot>, OAuthError> {
    let auth = format!("Bearer {access_token}");
    let dash_base = dashboard_base_override
        .unwrap_or(CURSOR_DASHBOARD_BASE_URL)
        .trim_end_matches('/');
    let headers = [
        ("Authorization", auth.as_str()),
        ("Connect-Protocol-Version", "1"),
        ("User-Agent", "Cursor/1.0"),
    ];

    let mut period_val: Option<Value> = None;
    let mut plan_val: Option<Value> = None;
    let mut hard_val: Option<Value> = None;

    for (method_name, slot) in [
        ("GetCurrentPeriodUsage", &mut period_val),
        ("GetPlanInfo", &mut plan_val),
        ("GetHardLimit", &mut hard_val),
    ] {
        let url = format!("{dash_base}/{method_name}");
        match http_json_over_node(
            connector,
            relay_node,
            landing_node,
            settings,
            "POST",
            &url,
            &headers,
            Some(("application/json", "{}")),
        )
        .await
        {
            Ok((429, _)) => {
                return Err(OAuthError::RateLimited(
                    "Cursor 配额接口限流 (HTTP 429)".to_string(),
                ));
            }
            Ok((401 | 403, _)) if method_name == "GetCurrentPeriodUsage" => {
                return Err(OAuthError::Revoked(
                    "Cursor Access Token 已失效或被吊销".to_string(),
                ));
            }
            Ok((status, body)) if (200..300).contains(&status) => {
                if let Ok(v) = serde_json::from_str::<Value>(&body) {
                    *slot = Some(v);
                }
            }
            _ => {}
        }
    }

    if let Some(snap) = parse_cursor_dashboard_quota(
        period_val.as_ref(),
        plan_val.as_ref(),
        hard_val.as_ref(),
        Utc::now().timestamp(),
    ) {
        return Ok(Some(snap));
    }

    // 回退 legacy /api/usage
    let legacy_url = legacy_usage_override.unwrap_or(CURSOR_LEGACY_USAGE_URL);
    match http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "GET",
        legacy_url,
        &[("Authorization", auth.as_str())],
        None,
    )
    .await
    {
        Ok((429, _)) => Err(OAuthError::RateLimited(
            "Cursor /api/usage 限流 (HTTP 429)".to_string(),
        )),
        Ok((status, body)) if (200..300).contains(&status) => {
            Ok(parse_cursor_legacy_usage_quota(&body))
        }
        _ => Ok(None),
    }
}

pub fn resolve_cursor_vscdb_path(custom_home: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(home) = custom_home {
        // 测试与自定义隔离主目录优先检查标准相对布局
        let win_like = home
            .join("AppData")
            .join("Roaming")
            .join("Cursor")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb");
        if win_like.is_file() {
            return Ok(win_like);
        }
        let mac_like = home
            .join("Library")
            .join("Application Support")
            .join("Cursor")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb");
        if mac_like.is_file() {
            return Ok(mac_like);
        }
        let linux_like = home
            .join(".config")
            .join("Cursor")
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
            .join("Cursor")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb"));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        return Ok(home
            .join("Library")
            .join("Application Support")
            .join("Cursor")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb"));
    }
    let home = resolve_home_dir(None)?;
    Ok(home
        .join(".config")
        .join("Cursor")
        .join("User")
        .join("globalStorage")
        .join("state.vscdb"))
}

/// 读取本机 Cursor state.vscdb 中的当前激活凭据
pub fn read_local_cursor_credential(
    custom_home: Option<&Path>,
) -> Result<Option<LocalPlatformCredential>, String> {
    let db_path = resolve_cursor_vscdb_path(custom_home)?;
    if !db_path.is_file() {
        return Ok(None);
    }
    let conn = rusqlite::Connection::open_with_flags(
        &db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("只读打开 Cursor state.vscdb 失败: {e}"))?;

    let mut stmt = conn
        .prepare(
            "SELECT key, value FROM ItemTable WHERE key IN (
                'cursorAuth/accessToken',
                'cursorAuth/refreshToken',
                'cursorAuth/cachedEmail',
                'cursorAuth/authId',
                'cursorAuth/stripeMembershipType',
                'cursorAuth/stripeSubscriptionStatus',
                'cursorAuth/cachedSignUpType',
                'cursorAuth/stripeMembershipAuthId'
            )",
        )
        .map_err(|e| format!("查询 Cursor ItemTable 失败: {e}"))?;

    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let rows = stmt
        .query_map([], |row| {
            let k: String = row.get(0)?;
            let v_ref = row.get_ref(1)?;
            let v_str = match v_ref {
                rusqlite::types::ValueRef::Text(bytes) => {
                    String::from_utf8_lossy(bytes).into_owned()
                }
                rusqlite::types::ValueRef::Blob(bytes) => {
                    String::from_utf8_lossy(bytes).into_owned()
                }
                _ => String::new(),
            };
            Ok((k, v_str))
        })
        .map_err(|e| format!("读取 Cursor ItemTable 行失败: {e}"))?;

    for r in rows.flatten() {
        let trimmed = r.1.trim().to_string();
        if !trimmed.is_empty() {
            fields.insert(r.0, trimmed);
        }
    }

    let access_token = fields.get("cursorAuth/accessToken").cloned();
    let refresh_token = fields.get("cursorAuth/refreshToken").cloned();
    if access_token.is_none() && refresh_token.is_none() {
        return Ok(None);
    }

    let safe_storage_encrypted = access_token
        .as_deref()
        .is_some_and(|t| t.starts_with("cursor-safe-storage:"))
        || refresh_token
            .as_deref()
            .is_some_and(|t| t.starts_with("cursor-safe-storage:"));

    let mut email = fields.get("cursorAuth/cachedEmail").cloned().unwrap_or_default();
    let mut auth_id = fields
        .get("cursorAuth/stripeMembershipAuthId")
        .or_else(|| fields.get("cursorAuth/authId"))
        .cloned();
    let mut expiry_ts = 0i64;

    if !safe_storage_encrypted {
        if let Some(at) = access_token.as_deref() {
            if let Some(claims) = decode_jwt_payload_unverified(at) {
                if email.is_empty() {
                    if let Some(e) = claims.get("email").and_then(Value::as_str) {
                        email = e.trim().to_string();
                    }
                }
                if auth_id.is_none() {
                    auth_id = claims
                        .get("sub")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string());
                }
                if let Some(exp) = claims.get("exp").and_then(Value::as_i64) {
                    expiry_ts = exp;
                }
            }
        }
    }

    if email.is_empty() {
        email = auth_id
            .as_deref()
            .map(|id| format!("{id}@cursor.local"))
            .unwrap_or_else(|| "cursor-local@cursor.local".to_string());
    }

    let mut meta = BTreeMap::new();
    if let Some(aid) = auth_id {
        meta.insert("auth_id".to_string(), aid);
    }
    if let Some(sign_up) = fields.get("cursorAuth/cachedSignUpType") {
        meta.insert("sign_up_type".to_string(), sign_up.clone());
    }
    if safe_storage_encrypted {
        meta.insert("safe_storage".to_string(), "true".to_string());
    }

    let plan_tier = fields
        .get("cursorAuth/stripeMembershipType")
        .map(|s| s.to_ascii_uppercase());

    Ok(Some(LocalPlatformCredential {
        platform: PLATFORM_CURSOR.to_string(),
        auth_mode: "oauth".to_string(),
        email,
        display_name: None,
        plan_tier,
        access_token,
        refresh_token,
        id_token: None,
        api_key: None,
        expiry_timestamp: expiry_ts,
        provider_meta: meta,
        extra_secrets: BTreeMap::new(),
        note: if safe_storage_encrypted {
            Some("检测到 Cursor Electron safeStorage 加密封装凭据，建议使用 Deep-Control PKCE 授权入库以获得明文 Token".to_string())
        } else {
            None
        },
    }))
}

/// 单 SQLite 事务清理旧订阅缓存键并原子写入目标 Cursor 账号凭据（失败自动回滚）
pub fn write_local_cursor_credential(
    access_token: &str,
    refresh_token: Option<&str>,
    email: &str,
    auth_id: Option<&str>,
    membership_type: Option<&str>,
    custom_home: Option<&Path>,
) -> Result<Vec<String>, String> {
    let db_path = resolve_cursor_vscdb_path(custom_home)?;
    if !db_path.is_file() {
        return Err(format!(
            "未找到 Cursor state.vscdb ({})，请先启动一次 Cursor IDE",
            db_path.display()
        ));
    }
    let mut conn = rusqlite::Connection::open(&db_path)
        .map_err(|e| format!("打开 Cursor state.vscdb 失败（请确认已关闭 Cursor.exe 防锁冲突）: {e}"))?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(3));

    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("开启 Cursor SQLite 事务失败（数据库可能正被 Cursor 锁定）: {e}"))?;

    // 1. 先清理全部 9 项旧账号/订阅缓存键，杜绝 Cursor 3.x+ 残留旧会员缓存
    for stale_key in CURSOR_STALE_AUTH_KEYS {
        tx.execute("DELETE FROM ItemTable WHERE key = ?1", [stale_key])
            .map_err(|e| format!("清理旧缓存键 {stale_key} 失败（已回滚）: {e}"))?;
    }

    // 2. 写入新账号核心凭据与 stripeMembershipAuthId
    let mut entries: Vec<(&str, String)> = vec![
        ("cursorAuth/accessToken", access_token.trim().to_string()),
        ("cursorAuth/cachedEmail", email.trim().to_string()),
        ("cursorAuth/cachedSignUpType", "Auth_0".to_string()),
    ];
    if let Some(rt) = refresh_token.map(str::trim).filter(|s| !s.is_empty()) {
        entries.push(("cursorAuth/refreshToken", rt.to_string()));
    }
    let resolved_auth_id = auth_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            decode_jwt_payload_unverified(access_token)
                .and_then(|v| v.get("sub").and_then(Value::as_str).map(str::to_string))
        });
    if let Some(aid) = resolved_auth_id {
        entries.push(("cursorAuth/authId", aid.clone()));
        entries.push(("cursorAuth/stripeMembershipAuthId", aid));
    }
    if let Some(mt) = membership_type.map(str::trim).filter(|s| !s.is_empty()) {
        entries.push(("cursorAuth/stripeMembershipType", mt.to_ascii_lowercase()));
    }

    for (k, v) in entries {
        tx.execute(
            "INSERT OR REPLACE INTO ItemTable (key, value) VALUES (?1, ?2)",
            rusqlite::params![k, v],
        )
        .map_err(|e| format!("写入 {k} 失败（已自动回滚）: {e}"))?;
    }

    tx.commit()
        .map_err(|e| format!("提交 Cursor state.vscdb 事务失败: {e}"))?;

    Ok(vec![format!("Cursor state.vscdb ({})", db_path.display())])
}

// =========================================================================
// 2. GITHUB COPILOT（公开 Device Flow / copilot_internal/user / hosts.json）
// =========================================================================

/// GitHub Copilot CLI / IDE 公开 OAuth App Client ID（Device Flow 无需任何 client_secret）
pub const COPILOT_DEVICE_CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
pub const GITHUB_DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
pub const GITHUB_DEVICE_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
pub const GITHUB_API_BASE_URL: &str = "https://api.github.com";

#[derive(Debug, Clone)]
pub struct CopilotDeviceCodeStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval_secs: u64,
    pub expires_in: i64,
}

#[derive(Debug, Clone)]
pub enum CopilotDevicePollOutcome {
    Pending,
    SlowDown,
    Completed(String),
    Expired,
    Denied,
    Failed(String),
}

pub async fn start_copilot_device_auth(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    endpoint_override: Option<&str>,
) -> Result<CopilotDeviceCodeStart, OAuthError> {
    let url = endpoint_override.unwrap_or(GITHUB_DEVICE_CODE_URL);
    let form = form_urlencode(&[
        ("client_id", COPILOT_DEVICE_CLIENT_ID),
        ("scope", "read:user user:email"),
    ]);
    let (status, body) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        url,
        &[
            ("Accept", "application/json"),
            ("User-Agent", "GithubCopilot/1.300.0"),
        ],
        Some(("application/x-www-form-urlencoded", &form)),
    )
    .await?;

    if status == 429 {
        return Err(OAuthError::RateLimited(
            "GitHub Device Flow 请求过于频繁 (HTTP 429)".to_string(),
        ));
    }
    if !(200..300).contains(&status) {
        return Err(OAuthError::Protocol(format!(
            "申请 GitHub Device Code 失败 (HTTP {status})"
        )));
    }
    let val: Value = serde_json::from_str(&body)
        .map_err(|_| OAuthError::Protocol("GitHub Device Code 响应非 JSON".to_string()))?;
    let device_code = val
        .get("device_code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("响应缺少 device_code".to_string()))?
        .to_string();
    let user_code = val
        .get("user_code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("响应缺少 user_code".to_string()))?
        .to_string();
    let verification_uri = val
        .get("verification_uri")
        .and_then(Value::as_str)
        .unwrap_or("https://github.com/login/device")
        .to_string();
    let interval_secs = val.get("interval").and_then(Value::as_u64).unwrap_or(5).max(5);
    let expires_in = val.get("expires_in").and_then(Value::as_i64).unwrap_or(900);

    Ok(CopilotDeviceCodeStart {
        device_code,
        user_code,
        verification_uri,
        interval_secs,
        expires_in,
    })
}

pub async fn poll_copilot_device_auth(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    device_code: &str,
    endpoint_override: Option<&str>,
) -> CopilotDevicePollOutcome {
    let url = endpoint_override.unwrap_or(GITHUB_DEVICE_TOKEN_URL);
    let form = form_urlencode(&[
        ("client_id", COPILOT_DEVICE_CLIENT_ID),
        ("device_code", device_code),
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
    ]);
    let resp = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        url,
        &[
            ("Accept", "application/json"),
            ("User-Agent", "GithubCopilot/1.300.0"),
        ],
        Some(("application/x-www-form-urlencoded", &form)),
    )
    .await;

    let (status, body) = match resp {
        Ok(r) => r,
        Err(e) => return CopilotDevicePollOutcome::Failed(e.to_string()),
    };
    if !(200..300).contains(&status) {
        return CopilotDevicePollOutcome::Failed(format!("GitHub Device 轮询返回 HTTP {status}"));
    }
    let Ok(val) = serde_json::from_str::<Value>(&body) else {
        return CopilotDevicePollOutcome::Pending;
    };
    if let Some(tok) = val
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return CopilotDevicePollOutcome::Completed(tok.to_string());
    }
    match val.get("error").and_then(Value::as_str).unwrap_or("") {
        "authorization_pending" => CopilotDevicePollOutcome::Pending,
        "slow_down" => CopilotDevicePollOutcome::SlowDown,
        "expired_token" => CopilotDevicePollOutcome::Expired,
        "access_denied" => CopilotDevicePollOutcome::Denied,
        other => CopilotDevicePollOutcome::Failed(format!("GitHub 授权返回错误: {other}")),
    }
}

/// 解析 GitHub `/copilot_internal/user` 官方配额快照（支持 Premium / Chat / Completions 与 unlimited）
pub fn parse_copilot_internal_user_quota(body: &str, now_ts: i64) -> Option<AccountQuotaSnapshot> {
    let val: Value = serde_json::from_str(body).ok()?;
    let plan_raw = val
        .get("copilot_plan")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let plan_tier = plan_raw.map(|s| {
        let low = s.to_ascii_lowercase();
        if low.contains("enterprise") {
            "ENTERPRISE".to_string()
        } else if low.contains("business") {
            "BUSINESS".to_string()
        } else if low.contains("pro_plus") || low.contains("pro+") {
            "PRO+".to_string()
        } else if low.contains("individual") || low.contains("pro") {
            "PRO".to_string()
        } else if low.contains("free") {
            "FREE".to_string()
        } else {
            s.to_ascii_uppercase()
        }
    });
    let plan_label = plan_raw.map(|s| format!("GitHub Copilot ({s})"));
    let reset_ts = val
        .get("quota_reset_date_utc")
        .or_else(|| val.get("quota_reset_date"))
        .and_then(parse_rfc3339_or_unix_ts);
    let reset_hint = reset_ts.map(|ts| format_reset_countdown_from_ts(ts, now_ts));
    let reset_iso = reset_ts
        .and_then(|t| DateTime::<Utc>::from_timestamp(t, 0).map(|d| d.to_rfc3339()));

    let mut buckets = Vec::new();
    if let Some(qs) = val.get("quota_snapshots").and_then(Value::as_object) {
        for (prop, label) in [
            ("premium_interactions", "高级对话"),
            ("chat", "Chat 对话"),
            ("completions", "代码补全"),
        ] {
            let Some(el) = qs.get(prop).and_then(Value::as_object) else {
                continue;
            };
            let unlimited = el.get("unlimited").and_then(Value::as_bool).unwrap_or(false);
            if unlimited {
                buckets.push(AccountQuotaBucket {
                    key: format!("copilot:{prop}"),
                    label: label.to_string(),
                    remaining_percent: 100,
                    reset_hint: Some("无限制".to_string()),
                    reset_at: None,
                    tone: "ok".to_string(),
                    period: Some("unlimited".to_string()),
                    blocked_by_weekly: false,
                });
            } else if let Some(pr) = el.get("percent_remaining").and_then(Value::as_f64) {
                let rem = pr.clamp(0.0, 100.0).round() as i32;
                let sub_hint = match (
                    el.get("remaining").and_then(Value::as_i64),
                    el.get("entitlement").and_then(Value::as_i64),
                ) {
                    (Some(r), Some(e)) if e > 0 => Some(format!("{r}/{e}")),
                    _ => reset_hint.clone(),
                };
                buckets.push(AccountQuotaBucket {
                    key: format!("copilot:{prop}"),
                    label: label.to_string(),
                    remaining_percent: rem,
                    reset_hint: sub_hint,
                    reset_at: reset_iso.clone(),
                    tone: tone_for_remaining(rem),
                    period: Some("monthly".to_string()),
                    blocked_by_weekly: false,
                });
            }
        }
    }

    if plan_tier.is_none() && buckets.is_empty() {
        return None;
    }

    Some(AccountQuotaSnapshot {
        plan_tier,
        plan_label,
        subscription_expires_at: None,
        buckets,
        source: "copilot_internal".to_string(),
        fetched_at: Some(Local::now().fixed_offset()),
        error: None,
    })
}

#[derive(Debug, Clone)]
pub struct CopilotUserAndQuota {
    pub login: Option<String>,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub quota: Option<AccountQuotaSnapshot>,
}

/// 经独立出口拉取 GitHub 用户信息与 Copilot 官方配额
pub async fn fetch_copilot_user_and_quota(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    github_token: &str,
    api_base_override: Option<&str>,
) -> Result<CopilotUserAndQuota, OAuthError> {
    let base = api_base_override
        .unwrap_or(GITHUB_API_BASE_URL)
        .trim_end_matches('/');
    let bearer = format!("Bearer {github_token}");
    let token_hdr = format!("token {github_token}");

    let mut login: Option<String> = None;
    let mut email: Option<String> = None;
    let mut display_name: Option<String> = None;

    if let Ok((status, body)) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "GET",
        &format!("{base}/user"),
        &[
            ("Authorization", bearer.as_str()),
            ("Accept", "application/vnd.github+json"),
            ("X-GitHub-Api-Version", "2025-04-01"),
            ("User-Agent", "AgentProxyHub/2.4"),
        ],
        None,
    )
    .await
    {
        if status == 401 {
            return Err(OAuthError::Revoked(
                "GitHub Token 已失效或被撤销 (HTTP 401)".to_string(),
            ));
        }
        if status == 429 {
            return Err(OAuthError::RateLimited(
                "GitHub API 触发限流 (HTTP 429)".to_string(),
            ));
        }
        if (200..300).contains(&status) {
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                login = v
                    .get("login")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                email = v
                    .get("email")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                display_name = v
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
            }
        }
    }

    let (q_status, q_body) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "GET",
        &format!("{base}/copilot_internal/user"),
        &[
            ("Authorization", token_hdr.as_str()),
            ("Accept", "application/json"),
            ("Editor-Version", "vscode/1.99.0"),
            ("User-Agent", "GithubCopilot/1.300.0"),
        ],
        None,
    )
    .await?;

    if q_status == 401 {
        return Err(OAuthError::Revoked(
            "GitHub Copilot 凭据无效或已吊销 (HTTP 401)".to_string(),
        ));
    }
    if q_status == 429 {
        return Err(OAuthError::RateLimited(
            "GitHub Copilot 配额接口限流 (HTTP 429)".to_string(),
        ));
    }

    let quota = if (200..300).contains(&q_status) {
        parse_copilot_internal_user_quota(&q_body, Utc::now().timestamp())
    } else {
        None
    };

    Ok(CopilotUserAndQuota {
        login,
        email,
        display_name,
        quota,
    })
}

fn resolve_copilot_config_dirs(custom_home: Option<&Path>) -> Result<Vec<PathBuf>, String> {
    if let Some(h) = custom_home {
        return Ok(vec![
            h.join(".config").join("github-copilot"),
            h.join("AppData").join("Local").join("github-copilot"),
        ]);
    }
    let mut dirs_vec = Vec::new();
    #[cfg(windows)]
    if let Some(local) = dirs::data_local_dir() {
        dirs_vec.push(local.join("github-copilot"));
    }
    if let Some(home) = dirs::home_dir() {
        let cfg = home.join(".config").join("github-copilot");
        if !dirs_vec.contains(&cfg) {
            dirs_vec.push(cfg);
        }
    }
    if dirs_vec.is_empty() {
        return Err("无法定位 github-copilot 配置目录".to_string());
    }
    Ok(dirs_vec)
}

pub fn read_local_copilot_credential(
    custom_home: Option<&Path>,
) -> Result<Option<LocalPlatformCredential>, String> {
    let dirs_vec = resolve_copilot_config_dirs(custom_home)?;
    for dir in dirs_vec {
        for fname in ["hosts.json", "apps.json"] {
            let p = dir.join(fname);
            if !p.is_file() {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&p) else {
                continue;
            };
            let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            for (host_key, entry) in map {
                let Some(tok) = entry
                    .get("oauth_token")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let user = entry
                    .get("user")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let mut meta = BTreeMap::new();
                if let Some(ref u) = user {
                    meta.insert("github_login".to_string(), u.clone());
                }
                meta.insert("github_host".to_string(), host_key.clone());
                let email = user
                    .clone()
                    .map(|u| {
                        if u.contains('@') {
                            u
                        } else {
                            format!("{u}@github.com")
                        }
                    })
                    .unwrap_or_else(|| "copilot-local@github.com".to_string());
                return Ok(Some(LocalPlatformCredential {
                    platform: PLATFORM_COPILOT.to_string(),
                    auth_mode: "device_code".to_string(),
                    email,
                    display_name: user,
                    plan_tier: None,
                    access_token: Some(tok.to_string()),
                    refresh_token: Some(tok.to_string()),
                    id_token: None,
                    api_key: None,
                    expiry_timestamp: 0,
                    provider_meta: meta,
                    extra_secrets: BTreeMap::new(),
                    note: None,
                }));
            }
        }
    }
    Ok(None)
}

/// 原子写入 github-copilot 的 hosts.json 与 apps.json
pub fn write_local_copilot_credential(
    github_login: &str,
    github_token: &str,
    custom_home: Option<&Path>,
) -> Result<Vec<String>, String> {
    let dirs_vec = resolve_copilot_config_dirs(custom_home)?;
    let target_dir = dirs_vec
        .first()
        .cloned()
        .ok_or_else(|| "无法定位 github-copilot 配置目录".to_string())?;
    fs::create_dir_all(&target_dir)
        .map_err(|e| format!("创建 github-copilot 目录失败: {e}"))?;

    let login_clean = github_login
        .trim()
        .trim_end_matches("@github.com")
        .to_string();
    let mut written = Vec::new();

    for (fname, key) in [
        ("hosts.json", "github.com".to_string()),
        (
            "apps.json",
            format!("github.com:{COPILOT_DEVICE_CLIENT_ID}"),
        ),
    ] {
        let p = target_dir.join(fname);
        let mut root = if p.is_file() {
            fs::read_to_string(&p)
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Map<String, Value>>(&s).ok())
                .unwrap_or_default()
        } else {
            serde_json::Map::new()
        };
        root.insert(
            key,
            json!({
                "user": login_clean,
                "oauth_token": github_token.trim(),
                "githubAppId": COPILOT_DEVICE_CLIENT_ID
            }),
        );
        let bytes = serde_json::to_vec_pretty(&Value::Object(root))
            .map_err(|e| format!("序列化 {fname} 失败: {e}"))?;
        atomic_write_bytes(&p, &bytes)?;
        written.push(p.display().to_string());
    }

    Ok(written)
}

/// 为指定 Copilot 账号准备独立的 VS Code --user-data-dir 隔离目录（避免 SecretStorage 串号）
pub fn prepare_isolated_vscode_profile(
    account_id: &str,
    custom_hub_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    let base = match custom_hub_dir {
        Some(dir) => dir.to_path_buf(),
        None => resolve_home_dir(None)?.join(".agent-proxy-hub"),
    };
    let safe_id: String = account_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let dir = base.join("profiles").join("copilot").join(if safe_id.is_empty() {
        "default".to_string()
    } else {
        safe_id
    });
    fs::create_dir_all(&dir).map_err(|e| format!("创建 VS Code 隔离目录失败: {e}"))?;
    Ok(dir)
}

// =========================================================================
// 3. KIRO（AWS Builder ID / IAM IDC OIDC + Social PKCE + getUsageLimits + 封禁态）
// =========================================================================

pub const KIRO_DEFAULT_REGION: &str = "us-east-1";
pub const KIRO_BUILDER_ID_START_URL: &str = "https://view.awsapps.com/start";
pub const KIRO_SOCIAL_PORTAL_URL: &str = "https://app.kiro.dev/signin";
pub const KIRO_SOCIAL_TOKEN_URL: &str = "https://prod.us-east-1.auth.desktop.kiro.dev/oauth/token";
pub const KIRO_SOCIAL_REFRESH_URL: &str =
    "https://prod.us-east-1.auth.desktop.kiro.dev/refreshToken";

pub fn normalize_kiro_region(raw: Option<&str>) -> String {
    let cleaned = raw
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 32
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        });
    cleaned.unwrap_or(KIRO_DEFAULT_REGION).to_string()
}

#[derive(Debug, Clone)]
pub struct KiroOidcClientRegistration {
    pub client_id: String,
    pub client_secret: String,
    pub client_secret_expires_at: i64,
}

#[derive(Debug, Clone)]
pub struct KiroOidcDeviceAuthStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri_complete: String,
    pub interval_secs: u64,
    pub expires_in: i64,
}

#[derive(Debug, Clone)]
pub enum KiroDevicePollOutcome {
    Pending,
    SlowDown,
    Completed {
        access_token: String,
        refresh_token: Option<String>,
        expires_in: i64,
    },
    Expired,
    Failed(String),
}

/// 动态注册 AWS SSO OIDC 公开客户端（零硬编码密钥）
pub async fn register_kiro_oidc_client(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    region: &str,
    oidc_base_override: Option<&str>,
) -> Result<KiroOidcClientRegistration, OAuthError> {
    let reg = normalize_kiro_region(Some(region));
    let base = oidc_base_override
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| format!("https://oidc.{reg}.amazonaws.com"));
    let payload = json!({
        "clientName": "Kiro IDE",
        "clientType": "public",
        "scopes": [
            "codewhisperer:completions",
            "codewhisperer:analysis",
            "codewhisperer:conversations",
            "codewhisperer:transformations",
            "codewhisperer:taskassist"
        ]
    })
    .to_string();

    let (status, body) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        &format!("{base}/client/register"),
        &[("User-Agent", "aws-sdk-rust/1.0 KiroIDE/1.0")],
        Some(("application/json", &payload)),
    )
    .await?;

    if status == 429 {
        return Err(OAuthError::RateLimited(
            "AWS OIDC 客户端注册触发限流 (HTTP 429)".to_string(),
        ));
    }
    if !(200..300).contains(&status) {
        return Err(OAuthError::Protocol(format!(
            "注册 Kiro AWS OIDC 客户端失败 (HTTP {status})"
        )));
    }
    let val: Value = serde_json::from_str(&body)
        .map_err(|_| OAuthError::Protocol("AWS OIDC 注册响应非 JSON".to_string()))?;
    let client_id = val
        .get("clientId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("响应缺少 clientId".to_string()))?
        .to_string();
    let client_secret = val
        .get("clientSecret")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("响应缺少 clientSecret".to_string()))?
        .to_string();
    let exp = val
        .get("clientSecretExpiresAt")
        .and_then(Value::as_i64)
        .unwrap_or(0);

    Ok(KiroOidcClientRegistration {
        client_id,
        client_secret,
        client_secret_expires_at: exp,
    })
}

/// 发起 Kiro AWS Builder ID / Enterprise IAM Identity Center 设备码授权
pub async fn start_kiro_oidc_device_auth(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    region: &str,
    client_id: &str,
    client_secret: &str,
    start_url: Option<&str>,
    oidc_base_override: Option<&str>,
) -> Result<KiroOidcDeviceAuthStart, OAuthError> {
    let reg = normalize_kiro_region(Some(region));
    let base = oidc_base_override
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| format!("https://oidc.{reg}.amazonaws.com"));
    let start = start_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(KIRO_BUILDER_ID_START_URL);
    let payload = json!({
        "clientId": client_id,
        "clientSecret": client_secret,
        "startUrl": start
    })
    .to_string();

    let (status, body) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        &format!("{base}/device_authorization"),
        &[("User-Agent", "aws-sdk-rust/1.0 KiroIDE/1.0")],
        Some(("application/json", &payload)),
    )
    .await?;

    if status == 429 {
        return Err(OAuthError::RateLimited(
            "AWS OIDC 设备码请求限流 (HTTP 429)".to_string(),
        ));
    }
    if !(200..300).contains(&status) {
        return Err(OAuthError::Protocol(format!(
            "申请 Kiro AWS 设备码失败 (HTTP {status})"
        )));
    }
    let val: Value = serde_json::from_str(&body)
        .map_err(|_| OAuthError::Protocol("AWS device_authorization 返回非 JSON".to_string()))?;
    let device_code = val
        .get("deviceCode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("响应缺少 deviceCode".to_string()))?
        .to_string();
    let user_code = val
        .get("userCode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("响应缺少 userCode".to_string()))?
        .to_string();
    let verification_uri_complete = val
        .get("verificationUriComplete")
        .or_else(|| val.get("verificationUri"))
        .and_then(Value::as_str)
        .unwrap_or(start)
        .to_string();
    let interval_secs = val.get("interval").and_then(Value::as_u64).unwrap_or(5).max(2);
    let expires_in = val.get("expiresIn").and_then(Value::as_i64).unwrap_or(600);

    Ok(KiroOidcDeviceAuthStart {
        device_code,
        user_code,
        verification_uri_complete,
        interval_secs,
        expires_in,
    })
}

/// 轮询 Kiro AWS OIDC 设备码换取 Access/Refresh Token
pub async fn poll_kiro_oidc_device_token(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    region: &str,
    client_id: &str,
    client_secret: &str,
    device_code: &str,
    oidc_base_override: Option<&str>,
) -> KiroDevicePollOutcome {
    let reg = normalize_kiro_region(Some(region));
    let base = oidc_base_override
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| format!("https://oidc.{reg}.amazonaws.com"));
    let payload = json!({
        "clientId": client_id,
        "clientSecret": client_secret,
        "grantType": "urn:ietf:params:oauth:grant-type:device_code",
        "deviceCode": device_code
    })
    .to_string();

    let resp = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        &format!("{base}/token"),
        &[("User-Agent", "aws-sdk-rust/1.0 KiroIDE/1.0")],
        Some(("application/json", &payload)),
    )
    .await;

    let (status, body) = match resp {
        Ok(r) => r,
        Err(e) => return KiroDevicePollOutcome::Failed(e.to_string()),
    };

    let val: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    if (200..300).contains(&status) {
        if let Some(at) = val
            .get("accessToken")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let rt = val
                .get("refreshToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let exp = val.get("expiresIn").and_then(Value::as_i64).unwrap_or(3600);
            return KiroDevicePollOutcome::Completed {
                access_token: at.to_string(),
                refresh_token: rt,
                expires_in: exp,
            };
        }
    }

    let err_code = val
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    match err_code.as_str() {
        "authorization_pending" => KiroDevicePollOutcome::Pending,
        "slow_down" => KiroDevicePollOutcome::SlowDown,
        "expired_token" => KiroDevicePollOutcome::Expired,
        _ => KiroDevicePollOutcome::Failed(format!("Kiro OIDC 轮询失败 (HTTP {status}: {err_code})")),
    }
}

/// 刷新 Kiro Token（自动区分 AWS OIDC 与 Kiro Social 两种模式）
pub async fn refresh_kiro_access_token(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    refresh_token: &str,
    region: Option<&str>,
    client_id: Option<&str>,
    client_secret: Option<&str>,
    endpoint_override: Option<&str>,
) -> Result<(String, Option<String>, i64), OAuthError> {
    if let (Some(cid), Some(csec)) = (
        client_id.filter(|s| !s.trim().is_empty()),
        client_secret.filter(|s| !s.trim().is_empty()),
    ) {
        let reg = normalize_kiro_region(region);
        let url = endpoint_override
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://oidc.{reg}.amazonaws.com/token"));
        let payload = json!({
            "clientId": cid,
            "clientSecret": csec,
            "grantType": "refresh_token",
            "refreshToken": refresh_token
        })
        .to_string();
        let (status, body) = http_json_over_node(
            connector,
            relay_node,
            landing_node,
            settings,
            "POST",
            &url,
            &[("User-Agent", "aws-sdk-rust/1.0 KiroIDE/1.0")],
            Some(("application/json", &payload)),
        )
        .await?;
        if status == 429 {
            return Err(OAuthError::RateLimited(
                "Kiro AWS OIDC 刷新限流 (HTTP 429)".to_string(),
            ));
        }
        if status == 400 || status == 401 {
            return Err(OAuthError::Revoked(
                "Kiro AWS OIDC Refresh Token 已失效或过期".to_string(),
            ));
        }
        if !(200..300).contains(&status) {
            return Err(OAuthError::Protocol(format!(
                "Kiro AWS OIDC 刷新返回 HTTP {status}"
            )));
        }
        let val: Value = serde_json::from_str(&body)
            .map_err(|_| OAuthError::Protocol("Kiro OIDC 刷新响应非 JSON".to_string()))?;
        let at = val
            .get("accessToken")
            .and_then(Value::as_str)
            .ok_or_else(|| OAuthError::Protocol("缺少 accessToken".to_string()))?
            .to_string();
        let rt = val
            .get("refreshToken")
            .and_then(Value::as_str)
            .map(str::to_string);
        let exp = val.get("expiresIn").and_then(Value::as_i64).unwrap_or(3600);
        return Ok((at, rt, exp));
    }

    // Kiro Social Login 刷新分支
    let url = endpoint_override.unwrap_or(KIRO_SOCIAL_REFRESH_URL);
    let payload = json!({ "refreshToken": refresh_token }).to_string();
    let (status, body) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        url,
        &[("User-Agent", "KiroIDE/1.0")],
        Some(("application/json", &payload)),
    )
    .await?;
    if status == 429 {
        return Err(OAuthError::RateLimited(
            "Kiro Social 刷新限流 (HTTP 429)".to_string(),
        ));
    }
    if status == 401 || status == 403 {
        return Err(OAuthError::Revoked(
            "Kiro Social Refresh Token 已失效".to_string(),
        ));
    }
    if !(200..300).contains(&status) {
        return Err(OAuthError::Protocol(format!(
            "Kiro Social 刷新返回 HTTP {status}"
        )));
    }
    let val: Value = serde_json::from_str(&body)
        .map_err(|_| OAuthError::Protocol("Kiro Social 刷新响应非 JSON".to_string()))?;
    let at = val
        .get("accessToken")
        .and_then(Value::as_str)
        .ok_or_else(|| OAuthError::Protocol("缺少 accessToken".to_string()))?
        .to_string();
    let rt = val
        .get("refreshToken")
        .and_then(Value::as_str)
        .map(str::to_string);
    let exp = val.get("expiresIn").and_then(Value::as_i64).unwrap_or(3600);
    Ok((at, rt, exp))
}

#[derive(Debug, Clone, Default)]
pub struct KiroQuotaParseResult {
    pub email: Option<String>,
    pub plan_tier: Option<String>,
    pub quota: Option<AccountQuotaSnapshot>,
    pub banned: bool,
    pub ban_reason: Option<String>,
}

fn is_kiro_ban_text(raw: &str) -> bool {
    let low = raw.to_ascii_lowercase();
    low.contains("banned")
        || low.contains("suspended")
        || low.contains("accountsuspended")
        || low.contains("temporarily_suspended")
}

/// 解析 AWS CodeWhisperer / Kiro `getUsageLimits` 响应（Prompt Credits + Bonus Credits + 封禁态识别）
pub fn parse_kiro_usage_limits_json(body: &str, now_ts: i64) -> KiroQuotaParseResult {
    let mut res = KiroQuotaParseResult::default();
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        if is_kiro_ban_text(body) {
            res.banned = true;
            res.ban_reason = Some(body.trim().chars().take(180).collect());
        }
        return res;
    };

    // 1. 封禁状态检测（对标 cockpit-tools kiro_account.rs）
    let err_reason = val
        .get("reason")
        .or_else(|| val.get("message"))
        .or_else(|| val.get("errorMessage"))
        .or_else(|| val.get("__type"))
        .and_then(Value::as_str);
    let acct_status = val
        .get("accountStatus")
        .or_else(|| val.get("status"))
        .and_then(Value::as_str);
    if err_reason.is_some_and(is_kiro_ban_text) || acct_status.is_some_and(is_kiro_ban_text) {
        res.banned = true;
        res.ban_reason = err_reason
            .or(acct_status)
            .map(|s| s.trim().to_string());
    }

    res.email = val
        .get("userInfo")
        .and_then(|u| u.get("email"))
        .or_else(|| val.get("email"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let sub_title = val
        .get("subscriptionInfo")
        .and_then(|s| s.get("subscriptionTitle").or_else(|| s.get("type")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    res.plan_tier = sub_title.map(|s| {
        let up = s.to_ascii_uppercase();
        if up.contains("POWER") || up.contains("ULTRA") {
            "PRO+".to_string()
        } else if up.contains("PRO") {
            "PRO".to_string()
        } else if up.contains("ENTERPRISE") {
            "ENTERPRISE".to_string()
        } else if up.contains("FREE") {
            "FREE".to_string()
        } else {
            up
        }
    });

    let reset_ts = val
        .get("nextDateReset")
        .and_then(parse_rfc3339_or_unix_ts);
    let reset_hint = reset_ts.map(|ts| format_reset_countdown_from_ts(ts, now_ts));
    let reset_iso = reset_ts
        .and_then(|t| DateTime::<Utc>::from_timestamp(t, 0).map(|d| d.to_rfc3339()));

    let mut buckets = Vec::new();
    if let Some(list) = val.get("usageBreakdownList").and_then(Value::as_array) {
        for item in list {
            // 主 Prompt Credits
            let total = item
                .get("usageLimitWithPrecision")
                .or_else(|| item.get("usageLimit"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let used = item
                .get("currentUsageWithPrecision")
                .or_else(|| item.get("currentUsage"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if total > 0.0 && !buckets.iter().any(|b: &AccountQuotaBucket| b.key == "kiro:credits") {
                let rem_val = (total - used).max(0.0);
                let rem_pct = ((rem_val * 100.0) / total).clamp(0.0, 100.0).round() as i32;
                buckets.push(AccountQuotaBucket {
                    key: "kiro:credits".to_string(),
                    label: "Prompt Credits".to_string(),
                    remaining_percent: rem_pct,
                    reset_hint: Some(format!(
                        "{} / {}",
                        rem_val.round() as i64,
                        total.round() as i64
                    )),
                    reset_at: reset_iso.clone(),
                    tone: tone_for_remaining(rem_pct),
                    period: Some("monthly".to_string()),
                    blocked_by_weekly: false,
                });
            }

            // Bonus / Free Trial Credits
            if let Some(ft) = item.get("freeTrialInfo").and_then(Value::as_object) {
                let b_total = ft
                    .get("usageLimitWithPrecision")
                    .or_else(|| ft.get("usageLimit"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let b_used = ft
                    .get("currentUsageWithPrecision")
                    .or_else(|| ft.get("currentUsage"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                if b_total > 0.0
                    && !buckets.iter().any(|b: &AccountQuotaBucket| b.key == "kiro:bonus")
                {
                    let b_rem = (b_total - b_used).max(0.0);
                    let b_pct = ((b_rem * 100.0) / b_total).clamp(0.0, 100.0).round() as i32;
                    let exp_hint = ft
                        .get("freeTrialExpiry")
                        .and_then(parse_rfc3339_or_unix_ts)
                        .map(|ts| {
                            let days = ((ts - now_ts).max(0) as f64 / 86400.0).ceil() as i64;
                            format!("{days}d 到期")
                        })
                        .or_else(|| {
                            Some(format!(
                                "{} / {}",
                                b_rem.round() as i64,
                                b_total.round() as i64
                            ))
                        });
                    buckets.push(AccountQuotaBucket {
                        key: "kiro:bonus".to_string(),
                        label: "Bonus Credits".to_string(),
                        remaining_percent: b_pct,
                        reset_hint: exp_hint,
                        reset_at: None,
                        tone: tone_for_remaining(b_pct),
                        period: Some("bonus".to_string()),
                        blocked_by_weekly: false,
                    });
                }
            }
        }
    }

    if !buckets.is_empty() || res.plan_tier.is_some() {
        res.quota = Some(AccountQuotaSnapshot {
            plan_tier: res.plan_tier.clone(),
            plan_label: sub_title
                .map(|s| format!("Kiro {s}"))
                .or_else(|| reset_hint.map(|h| format!("Kiro · {h}"))),
            subscription_expires_at: None,
            buckets,
            source: "kiro_usage".to_string(),
            fetched_at: Some(Local::now().fixed_offset()),
            error: res.ban_reason.clone(),
        });
    }

    res
}

/// 经独立出口拉取 Kiro 官方用量与封禁状态
pub async fn fetch_kiro_plan_and_quota(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    access_token: &str,
    region: Option<&str>,
    profile_arn: Option<&str>,
    endpoint_override: Option<&str>,
) -> Result<KiroQuotaParseResult, OAuthError> {
    let reg = normalize_kiro_region(region);
    let mut url = Url::parse(
        endpoint_override
            .unwrap_or(&format!("https://q.{reg}.amazonaws.com/getUsageLimits")),
    )
    .map_err(|e| OAuthError::Protocol(format!("无效 Kiro 用量 URL: {e}")))?;
    url.query_pairs_mut()
        .append_pair("origin", "AI_EDITOR")
        .append_pair("resourceType", "AGENTIC_REQUEST");
    if let Some(arn) = profile_arn.map(str::trim).filter(|s| !s.is_empty()) {
        url.query_pairs_mut().append_pair("profileArn", arn);
    }

    let auth = format!("Bearer {access_token}");
    let (status, body) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "GET",
        url.as_str(),
        &[
            ("Authorization", auth.as_str()),
            ("User-Agent", "aws-sdk-rust/1.0 KiroIDE/1.0"),
        ],
        None,
    )
    .await?;

    if status == 429 {
        return Err(OAuthError::RateLimited(
            "Kiro getUsageLimits 限流 (HTTP 429)".to_string(),
        ));
    }
    if status == 401 {
        return Err(OAuthError::Revoked(
            "Kiro Access Token 已失效或过期 (HTTP 401)".to_string(),
        ));
    }
    if status == 403 {
        let mut parsed = parse_kiro_usage_limits_json(&body, Utc::now().timestamp());
        if !parsed.banned && is_kiro_ban_text(&body) {
            parsed.banned = true;
            parsed.ban_reason = Some("AWS 返回 HTTP 403：账号已被封禁或暂停 (SUSPENDED)".to_string());
        }
        if !parsed.banned {
            return Err(OAuthError::Revoked(
                "Kiro 用量接口返回 HTTP 403：鉴权被拒或凭据已失效".to_string(),
            ));
        }
        return Ok(parsed);
    }
    if !(200..300).contains(&status) {
        return Err(OAuthError::Protocol(format!(
            "Kiro 用量接口返回 HTTP {status}"
        )));
    }
    Ok(parse_kiro_usage_limits_json(&body, Utc::now().timestamp()))
}

/// 校验 Kiro OIDC `client_id_hash` 必须为 16~128 位纯十六进制，防止路径穿越
pub fn is_valid_kiro_client_id_hash(raw: &str) -> bool {
    let s = raw.trim();
    (16..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn resolve_kiro_sso_cache_dir(custom_home: Option<&Path>) -> Result<PathBuf, String> {
    let home = resolve_home_dir(custom_home)?;
    Ok(home.join(".aws").join("sso").join("cache"))
}

/// 读取本机 `~/.aws/sso/cache/kiro-auth-token.json` 及配套 `{clientIdHash}.json`
pub fn read_local_kiro_credential(
    custom_home: Option<&Path>,
) -> Result<Option<LocalPlatformCredential>, String> {
    let cache_dir = resolve_kiro_sso_cache_dir(custom_home)?;
    let token_path = cache_dir.join("kiro-auth-token.json");
    if !token_path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&token_path)
        .map_err(|e| format!("读取 kiro-auth-token.json 失败: {e}"))?;
    let val: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("解析 kiro-auth-token.json 失败: {e}"))?;

    let access_token = val
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let refresh_token = val
        .get("refreshToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if access_token.is_none() && refresh_token.is_none() {
        return Ok(None);
    }

    let expiry_ts = val
        .get("expiresAt")
        .and_then(parse_rfc3339_or_unix_ts)
        .unwrap_or(0);
    let region = normalize_kiro_region(val.get("region").and_then(Value::as_str));
    let auth_method = val
        .get("authMethod")
        .and_then(Value::as_str)
        .unwrap_or("IdC")
        .to_string();
    let provider = val
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("BuilderId")
        .to_string();
    let client_id_hash = val
        .get("clientIdHash")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let profile_arn = val
        .get("profileArn")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut meta = BTreeMap::new();
    meta.insert("idc_region".to_string(), region);
    meta.insert("auth_method".to_string(), auth_method);
    meta.insert("kiro_provider".to_string(), provider);
    if let Some(ref h) = client_id_hash {
        meta.insert("client_id_hash".to_string(), h.clone());
    }
    if let Some(ref arn) = profile_arn {
        meta.insert("profile_arn".to_string(), arn.clone());
    }
    if let Some(start) = val.get("startUrl").and_then(Value::as_str) {
        if !start.trim().is_empty() {
            meta.insert("start_url".to_string(), start.trim().to_string());
        }
    }

    // 读取同目录配套的 {clientIdHash}.json（提取 clientId + clientSecret 加密归档到 extra_secrets）
    let mut extra_secrets = BTreeMap::new();
    if let Some(ref hash) = client_id_hash.as_deref().filter(|h| is_valid_kiro_client_id_hash(h)) {
        let reg_path = cache_dir.join(format!("{hash}.json"));
        if reg_path.is_file() {
            if let Ok(reg_raw) = fs::read_to_string(&reg_path) {
                if let Ok(reg_val) = serde_json::from_str::<Value>(&reg_raw) {
                    if let Some(cid) = reg_val.get("clientId").and_then(Value::as_str) {
                        extra_secrets.insert("kiro_client_id".to_string(), cid.to_string());
                    }
                    if let Some(csec) = reg_val.get("clientSecret").and_then(Value::as_str) {
                        extra_secrets.insert("kiro_client_secret".to_string(), csec.to_string());
                    }
                    if let Some(exp) = reg_val.get("expiresAt").and_then(Value::as_str) {
                        meta.insert("client_expires_at".to_string(), exp.to_string());
                    }
                }
            }
        }
    }

    let email = val
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            access_token
                .as_deref()
                .and_then(decode_jwt_payload_unverified)
                .and_then(|v| v.get("email").and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_else(|| "kiro-local@aws.local".to_string());

    Ok(Some(LocalPlatformCredential {
        platform: PLATFORM_KIRO.to_string(),
        auth_mode: if extra_secrets.contains_key("kiro_client_id") {
            "device_code".to_string()
        } else {
            "oauth".to_string()
        },
        email,
        display_name: None,
        plan_tier: None,
        access_token,
        refresh_token,
        id_token: None,
        api_key: None,
        expiry_timestamp: expiry_ts,
        provider_meta: meta,
        extra_secrets,
        note: None,
    }))
}

/// 成套原子写入 `~/.aws/sso/cache/kiro-auth-token.json` 与配套 `{clientIdHash}.json`
pub fn write_local_kiro_credential(
    access_token: &str,
    refresh_token: Option<&str>,
    expiry_timestamp: i64,
    provider_meta: &BTreeMap<String, String>,
    kiro_client_id: Option<&str>,
    kiro_client_secret: Option<&str>,
    custom_home: Option<&Path>,
) -> Result<Vec<String>, String> {
    let cache_dir = resolve_kiro_sso_cache_dir(custom_home)?;
    fs::create_dir_all(&cache_dir)
        .map_err(|e| format!("创建 ~/.aws/sso/cache 目录失败: {e}"))?;

    let region = normalize_kiro_region(provider_meta.get("idc_region").map(String::as_str));
    let start_url = provider_meta
        .get("start_url")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(KIRO_BUILDER_ID_START_URL);
    let auth_method = provider_meta
        .get("auth_method")
        .map(String::as_str)
        .unwrap_or(if kiro_client_id.is_some() { "IdC" } else { "social" });
    let provider = provider_meta
        .get("kiro_provider")
        .map(String::as_str)
        .unwrap_or(if kiro_client_id.is_some() {
            "BuilderId"
        } else {
            "Google"
        });

    let mut written = Vec::new();
    let mut client_id_hash = provider_meta
        .get("client_id_hash")
        .map(|s| s.trim().to_string())
        .filter(|s| is_valid_kiro_client_id_hash(s));

    // 若为 AWS OIDC 模式且具备 clientId + clientSecret，先写配套 {clientIdHash}.json
    if let (Some(cid), Some(csec)) = (
        kiro_client_id.map(str::trim).filter(|s| !s.is_empty()),
        kiro_client_secret.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        let hash = client_id_hash
            .clone()
            .unwrap_or_else(|| sha1_hex_lower(start_url));
        client_id_hash = Some(hash.clone());
        let reg_path = cache_dir.join(format!("{hash}.json"));
        let reg_obj = json!({
            "clientId": cid,
            "clientSecret": csec,
            "expiresAt": provider_meta
                .get("client_expires_at")
                .cloned()
                .unwrap_or_else(|| (Utc::now() + chrono::Duration::days(89)).to_rfc3339())
        });
        let reg_bytes = serde_json::to_vec_pretty(&reg_obj)
            .map_err(|e| format!("序列化 Kiro OIDC 客户端注册文件失败: {e}"))?;
        atomic_write_bytes(&reg_path, &reg_bytes)?;
        written.push(reg_path.display().to_string());
    }

    let exp_iso = if expiry_timestamp > 0 {
        DateTime::<Utc>::from_timestamp(expiry_timestamp, 0)
            .unwrap_or_else(|| Utc::now() + chrono::Duration::minutes(55))
            .to_rfc3339()
    } else {
        (Utc::now() + chrono::Duration::minutes(55)).to_rfc3339()
    };

    let mut tok_obj = serde_json::Map::new();
    tok_obj.insert("accessToken".to_string(), Value::String(access_token.trim().to_string()));
    if let Some(rt) = refresh_token.map(str::trim).filter(|s| !s.is_empty()) {
        tok_obj.insert("refreshToken".to_string(), Value::String(rt.to_string()));
    }
    tok_obj.insert("expiresAt".to_string(), Value::String(exp_iso));
    tok_obj.insert("region".to_string(), Value::String(region));
    tok_obj.insert("authMethod".to_string(), Value::String(auth_method.to_string()));
    tok_obj.insert("provider".to_string(), Value::String(provider.to_string()));
    if let Some(h) = client_id_hash {
        tok_obj.insert("clientIdHash".to_string(), Value::String(h));
    }
    if let Some(arn) = provider_meta.get("profile_arn").filter(|s| !s.trim().is_empty()) {
        tok_obj.insert("profileArn".to_string(), Value::String(arn.clone()));
    }
    if auth_method.eq_ignore_ascii_case("idc") {
        tok_obj.insert("startUrl".to_string(), Value::String(start_url.to_string()));
    }

    let token_path = cache_dir.join("kiro-auth-token.json");
    let tok_bytes = serde_json::to_vec_pretty(&Value::Object(tok_obj))
        .map_err(|e| format!("序列化 kiro-auth-token.json 失败: {e}"))?;
    atomic_write_bytes(&token_path, &tok_bytes)?;
    written.push(token_path.display().to_string());

    Ok(written)
}

// =========================================================================
// 单元测试（覆盖 Cursor / Copilot / Kiro 核心读写、事务回滚与配额解析）
// =========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_vscdb_single_transaction_cleans_stale_keys_and_rolls_back_on_error() {
        let tmp = tempfile::tempdir().expect("tmp");
        let db_path = tmp
            .path()
            .join("AppData")
            .join("Roaming")
            .join("Cursor")
            .join("User")
            .join("globalStorage")
            .join("state.vscdb");
        fs::create_dir_all(db_path.parent().unwrap()).expect("mkdir");
        let conn = rusqlite::Connection::open(&db_path).expect("open db");
        conn.execute_batch(
            "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
             INSERT INTO ItemTable VALUES ('cursorAuth/accessToken', 'old-token');
             INSERT INTO ItemTable VALUES ('cursorAuth/cachedEmail', 'old@cursor.dev');
             INSERT INTO ItemTable VALUES ('cursorAuth/cachedTeam', 'legacy-team');
             INSERT INTO ItemTable VALUES ('cursorAuth/refreshToken', 'old-rt');
             INSERT INTO ItemTable VALUES ('unrelated/key', 'keep-me');",
        )
        .expect("seed db");
        drop(conn);

        // 1. 捕获旧本机账号
        let local = read_local_cursor_credential(Some(tmp.path()))
            .expect("read")
            .expect("some");
        assert_eq!(local.email, "old@cursor.dev");
        assert_eq!(local.access_token.as_deref(), Some("old-token"));

        // 2. 切号必须清除 cachedTeam 等旧缓存键，写入新凭据并保留 unrelated/key
        write_local_cursor_credential(
            "new-access-jwt",
            Some("new-rt"),
            "new@cursor.dev",
            Some("auth0|new_user"),
            Some("PRO"),
            Some(tmp.path()),
        )
        .expect("write cursor");

        let conn2 = rusqlite::Connection::open(&db_path).expect("reopen");
        let team_cnt: i64 = conn2
            .query_row(
                "SELECT count(*) FROM ItemTable WHERE key = 'cursorAuth/cachedTeam'",
                [],
                |r| r.get(0),
            )
            .expect("cnt");
        assert_eq!(team_cnt, 0);
        let auth_id: String = conn2
            .query_row(
                "SELECT value FROM ItemTable WHERE key = 'cursorAuth/stripeMembershipAuthId'",
                [],
                |r| r.get(0),
            )
            .expect("auth id");
        assert_eq!(auth_id, "auth0|new_user");
        let kept: String = conn2
            .query_row(
                "SELECT value FROM ItemTable WHERE key = 'unrelated/key'",
                [],
                |r| r.get(0),
            )
            .expect("kept");
        assert_eq!(kept, "keep-me");

        // 3. 模拟触发器写入失败时整事务自动回滚，旧凭据不受损
        conn2
            .execute_batch(
                "CREATE TRIGGER fail_insert BEFORE INSERT ON ItemTable
                 WHEN NEW.key = 'cursorAuth/cachedEmail'
                 BEGIN SELECT RAISE(ABORT, 'disk_err'); END;",
            )
            .expect("trigger");
        drop(conn2);
        let err = write_local_cursor_credential(
            "broken-at",
            None,
            "broken@cursor.dev",
            None,
            None,
            Some(tmp.path()),
        );
        assert!(err.is_err());

        let after_rollback = read_local_cursor_credential(Some(tmp.path()))
            .expect("read after rollback")
            .expect("still present");
        assert_eq!(after_rollback.email, "new@cursor.dev");
        assert_eq!(after_rollback.access_token.as_deref(), Some("new-access-jwt"));

        // 4. DashboardService 配额解析校验
        let pu = json!({
            "billingCycleEnd": "2026-12-20T00:00:00Z",
            "planUsage": { "totalPercentUsed": 22.0 },
            "spendLimitUsage": { "individualUsed": 320, "individualLimit": 2000 }
        });
        let pi = json!({ "planInfo": { "planName": "Pro" } });
        let snap = parse_cursor_dashboard_quota(Some(&pu), Some(&pi), None, 1_796_200_000)
            .expect("cursor quota");
        assert_eq!(snap.plan_tier.as_deref(), Some("PRO"));
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].remaining_percent, 78);
        assert_eq!(snap.buckets[1].remaining_percent, 84);
    }

    #[test]
    fn copilot_hosts_roundtrip_and_internal_quota_parser() {
        let tmp = tempfile::tempdir().expect("tmp");
        let written = write_local_copilot_credential("heyo-dev", "ghu_TestToken12345", Some(tmp.path()))
            .expect("write copilot");
        assert_eq!(written.len(), 2);

        let cred = read_local_copilot_credential(Some(tmp.path()))
            .expect("read copilot")
            .expect("some");
        assert_eq!(cred.provider_meta.get("github_login").map(String::as_str), Some("heyo-dev"));
        assert_eq!(cred.access_token.as_deref(), Some("ghu_TestToken12345"));

        let body = r#"{
            "copilot_plan": "individual",
            "quota_reset_date_utc": "2027-01-01T00:00:00Z",
            "quota_snapshots": {
                "premium_interactions": { "unlimited": false, "percent_remaining": 82.0, "remaining": 246, "entitlement": 300 },
                "chat": { "unlimited": true },
                "completions": { "unlimited": true }
            }
        }"#;
        let snap = parse_copilot_internal_user_quota(body, 1_796_200_000).expect("copilot snap");
        assert_eq!(snap.plan_tier.as_deref(), Some("PRO"));
        assert_eq!(snap.buckets.len(), 3);
        assert_eq!(snap.buckets[0].remaining_percent, 82);
        assert_eq!(snap.buckets[0].reset_hint.as_deref(), Some("246/300"));
        assert_eq!(snap.buckets[1].period.as_deref(), Some("unlimited"));
        assert_eq!(snap.buckets[1].reset_hint.as_deref(), Some("无限制"));
    }

    #[test]
    fn kiro_sso_cache_paired_write_and_usage_and_ban_detection() {
        let tmp = tempfile::tempdir().expect("tmp");
        let mut meta = BTreeMap::new();
        meta.insert("idc_region".to_string(), "us-east-1".to_string());
        meta.insert("start_url".to_string(), KIRO_BUILDER_ID_START_URL.to_string());

        let written = write_local_kiro_credential(
            "kiro_at_123",
            Some("kiro_rt_456"),
            1_796_300_000,
            &meta,
            Some("oidc_cid_001"),
            Some("oidc_csec_002"),
            Some(tmp.path()),
        )
        .expect("write kiro");
        assert_eq!(written.len(), 2);

        let cred = read_local_kiro_credential(Some(tmp.path()))
            .expect("read kiro")
            .expect("some");
        assert_eq!(cred.access_token.as_deref(), Some("kiro_at_123"));
        assert_eq!(cred.refresh_token.as_deref(), Some("kiro_rt_456"));
        assert_eq!(
            cred.extra_secrets.get("kiro_client_id").map(String::as_str),
            Some("oidc_cid_001")
        );
        assert_eq!(
            cred.extra_secrets.get("kiro_client_secret").map(String::as_str),
            Some("oidc_csec_002")
        );

        let ok_json = r#"{
            "userInfo": { "email": "builder.aws@outlook.com" },
            "subscriptionInfo": { "subscriptionTitle": "KIRO PRO" },
            "nextDateReset": "2027-01-01T00:00:00Z",
            "usageBreakdownList": [{
                "usageLimitWithPrecision": 1000.0,
                "currentUsageWithPrecision": 240.0,
                "freeTrialInfo": {
                    "usageLimitWithPrecision": 500.0,
                    "currentUsageWithPrecision": 40.0,
                    "freeTrialExpiry": "2026-12-20T00:00:00Z"
                }
            }]
        }"#;
        let parsed = parse_kiro_usage_limits_json(ok_json, 1_796_200_000);
        assert!(!parsed.banned);
        assert_eq!(parsed.email.as_deref(), Some("builder.aws@outlook.com"));
        assert_eq!(parsed.plan_tier.as_deref(), Some("PRO"));
        let snap = parsed.quota.expect("quota");
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].remaining_percent, 76);
        assert_eq!(snap.buckets[1].remaining_percent, 92);

        let banned_json = r#"{"__type":"AccountSuspendedException","message":"Account has been suspended due to abuse"}"#;
        let banned = parse_kiro_usage_limits_json(banned_json, 1_796_200_000);
        assert!(banned.banned);
        assert!(banned.ban_reason.is_some());
    }
}
