//! Antigravity 2.x/1.x 多账号管理引擎：
//! - 多格式导入解析（纯 RT / email----password----辅邮----2fa----rt / Cockpit Tools JSON）
//! - 零外部依赖 RFC 6238 TOTP 实时 6 位动态码生成（兼容 Base32 与 otpauth:// URI）
//! - 经由 UpstreamConnector::connect_chain 物理网卡直绑 + 独立节点隔离的 Google OAuth 2.0 换码/刷新/用户信息客户端
//! - Windows Credential Manager (UTF-8 JSON) / macOS Keychain / jetski-standalone-oauth-token / CLI / 1.x state.vscdb 原子读写

use aph_core::{
    AccountQuotaBucket, AccountQuotaSnapshot, IsolationSettings, ProxyNode,
};
use aph_net::UpstreamConnector;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
use base64::Engine;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use hmac::{Hmac, Mac};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::Sha1;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::Url;

pub const GOOGLE_OAUTH_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GOOGLE_OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const GOOGLE_OAUTH_USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v2/userinfo";
/// 对标 cockpit-tools：包含 Antigravity 2.x 所需的全部 scope（含 aicode）
pub const GOOGLE_OAUTH_SCOPES: &str = "openid https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile https://www.googleapis.com/auth/cclog https://www.googleapis.com/auth/experimentsandconfigs https://www.googleapis.com/auth/aicode";
/// Gemini CLI 官方 OAuth 标准 Scope（不含 Antigravity 专属 aicode/cclog，避免使用 Gemini CLI Client 授权时被拒）
pub const GEMINI_CLI_OAUTH_SCOPES: &str = "openid https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile";
/// Gemini CLI 官方公开客户端 ID 前缀（仅用于多候选排序优先命中，绝不含任何 client_secret）
pub const GEMINI_CLI_OFFICIAL_OAUTH_CLIENT_ID_PREFIX: &str = "681255809395-";
/// 对标 cockpit-tools：原生 Antigravity OAuth User-Agent
pub const NATIVE_OAUTH_USER_AGENT: &str = "vscode/1.X.X (Antigravity/4.3.0)";

/// Windows Credential Manager 单条目 Blob 硬上限为 2560 字节，留 60 字节安全余量
pub const WINDOWS_CRED_MAX_BYTES: usize = 2500;
#[cfg(windows)]
const AGY_KEYRING_TARGET_WIN: &str = "gemini:antigravity";
#[cfg(windows)]
const AGY_KEYRING_TARGET_UNIFIED_WIN: &str = "gemini:antigravity-unified";
#[cfg(target_os = "macos")]
const AGY_KEYRING_SERVICE_MAC: &str = "gemini";
#[cfg(any(windows, target_os = "macos"))]
const AGY_KEYRING_USER: &str = "antigravity";
#[cfg(any(windows, target_os = "macos"))]
const AGY_KEYRING_USER_UNIFIED: &str = "antigravity-unified";
const MAX_OAUTH_HTTP_BODY: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedAccountImportItem {
    pub line_number: usize,
    pub email: Option<String>,
    pub refresh_token: Option<String>,
    pub account_password: Option<String>,
    pub recovery_email: Option<String>,
    pub totp_secret: Option<String>,
    pub label: Option<String>,
    pub valid: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AntigravityTokenBundle {
    pub access_token: String,
    pub token_type: String,
    pub refresh_token: String,
    /// RFC 3339 UTC 时间字符串，例如 "2026-12-02T01:45:00Z"
    pub expiry: String,
    pub expiry_timestamp: i64,
    pub id_token: Option<String>,
    /// Antigravity 2.x 凭据顶层 `id_token_email`（即使 Windows 2560B 瘦身省略 id_token 仍会保留真实邮箱）
    #[serde(default)]
    pub email: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OAuthClientConfig {
    pub client_id: String,
    pub client_secret: String,
    pub token_endpoint_override: Option<String>,
    pub userinfo_endpoint_override: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OAuthTokenResponse {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    pub expires_in: i64,
    pub token_type: String,
}

#[derive(Debug, Clone)]
pub struct GoogleUserInfo {
    pub email: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone)]
pub enum OAuthError {
    Revoked(String),
    InvalidClient(String),
    ConfigMissing(String),
    RateLimited(String),
    Network(String),
    Protocol(String),
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Revoked(s)
            | Self::InvalidClient(s)
            | Self::ConfigMissing(s)
            | Self::RateLimited(s)
            | Self::Network(s)
            | Self::Protocol(s) => write!(f, "{s}"),
        }
    }
}

/// 本机已安装 Antigravity 自动发现的 OAuth 候选集合（用于免手填开箱即用）
#[derive(Debug, Clone)]
pub struct DiscoveredOAuthCandidates {
    pub client_ids: Vec<String>,
    pub client_secrets: Vec<String>,
    pub source_label: String,
}

impl std::error::Error for OAuthError {}

// ==================== 1. RFC 6238 TOTP 生成器 ====================

/// 标准化 2FA 密钥（兼容 Base32 含空格/连字符/小写，以及 otpauth://totp/... URI）
pub fn normalize_totp_secret(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("2FA 密钥不能为空".to_string());
    }

    let extracted = if trimmed.to_ascii_lowercase().starts_with("otpauth://") {
        let parsed = Url::parse(trimmed).map_err(|_| "无效的 otpauth:// URI 格式".to_string())?;
        parsed
            .query_pairs()
            .find(|(k, _)| k.eq_ignore_ascii_case("secret"))
            .map(|(_, v)| v.into_owned())
            .ok_or_else(|| "otpauth:// URI 中缺少 secret 参数".to_string())?
    } else {
        trimmed
            .strip_prefix("2fa:")
            .or_else(|| trimmed.strip_prefix("2FA:"))
            .or_else(|| trimmed.strip_prefix("totp:"))
            .or_else(|| trimmed.strip_prefix("TOTP:"))
            .unwrap_or(trimmed)
            .to_string()
    };

    let cleaned: String = extracted
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '=')
        .map(|c| c.to_ascii_uppercase())
        .collect();

    if cleaned.len() < 8 {
        return Err("2FA Base32 密钥长度过短".to_string());
    }
    if !cleaned
        .chars()
        .all(|c| matches!(c, 'A'..='Z' | '2'..='7'))
    {
        return Err("2FA 密钥包含非法 Base32 字符（仅允许 A-Z 与 2-7）".to_string());
    }

    // 校验可正确解码
    decode_base32_rfc4648(&cleaned)?;
    Ok(cleaned)
}

/// 纯 Rust RFC 4648 Base32 解码（零额外依赖）
pub fn decode_base32_rfc4648(input: &str) -> Result<Vec<u8>, String> {
    let mut buffer: u32 = 0;
    let mut bits_left: u8 = 0;
    let mut out = Vec::with_capacity(input.len() * 5 / 8);

    for ch in input.chars() {
        if ch.is_whitespace() || ch == '-' || ch == '=' {
            continue;
        }
        let val: u32 = match ch.to_ascii_uppercase() {
            'A'..='Z' => (ch.to_ascii_uppercase() as u32) - ('A' as u32),
            '2'..='7' => (ch as u32) - ('2' as u32) + 26,
            _ => return Err(format!("非法 Base32 字符: '{ch}'")),
        };
        buffer = (buffer << 5) | val;
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(((buffer >> bits_left) & 0xFF) as u8);
        }
    }
    if out.is_empty() {
        return Err("2FA 密钥解码结果为空".to_string());
    }
    Ok(out)
}

/// 在指定 Unix 时间戳（秒）生成标准 6 位 RFC 6238 TOTP 验证码及当前周期剩余秒数（1..=30）
pub fn generate_totp_at(secret: &str, unix_secs: u64) -> Result<(String, u32), String> {
    let normalized = normalize_totp_secret(secret)?;
    let key = decode_base32_rfc4648(&normalized)?;
    let step = unix_secs / 30;
    let remaining = (30 - (unix_secs % 30)) as u32;

    let mut mac = <Hmac<Sha1>>::new_from_slice(&key)
        .map_err(|e| format!("初始化 HMAC-SHA1 失败: {e}"))?;
    mac.update(&step.to_be_bytes());
    let digest = mac.finalize().into_bytes();

    let offset = (digest[19] & 0x0F) as usize;
    let binary = (((digest[offset] & 0x7F) as u32) << 24)
        | ((digest[offset + 1] as u32) << 16)
        | ((digest[offset + 2] as u32) << 8)
        | (digest[offset + 3] as u32);
    let otp = binary % 1_000_000;
    Ok((format!("{otp:06}"), remaining))
}

/// 生成当前时刻 6 位 TOTP 动态码与剩余秒数
pub fn generate_totp_now(secret: &str) -> Result<(String, u32), String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "系统时钟异常".to_string())?
        .as_secs();
    generate_totp_at(secret, now)
}

// ==================== 2. 多格式 RT + 密码 + 辅邮 + 2FA 批量解析器 ====================

fn looks_like_refresh_token(s: &str) -> bool {
    let t = s.trim();
    (t.starts_with("1//") || t.starts_with("1/"))
        && t.len() >= 20
        && !t.chars().any(char::is_whitespace)
}

fn looks_like_email(s: &str) -> bool {
    let t = s.trim();
    if t.len() < 5 || t.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((user, domain)) = t.split_once('@') else {
        return false;
    };
    !user.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
}

fn looks_like_totp_candidate(s: &str) -> bool {
    let t = s.trim();
    if t.to_ascii_lowercase().starts_with("otpauth://") {
        return normalize_totp_secret(t).is_ok();
    }
    let clean: String = t
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '=')
        .collect();
    if !(16..=64).contains(&clean.len()) {
        return false;
    }
    // 严格要求全为合法 Base32 字符且不含小写/特殊符号（避免高熵常规密码误判）
    clean
        .chars()
        .all(|c| matches!(c, 'A'..='Z' | '2'..='7'))
}

fn json_str_any(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(v) = obj.get(*k) {
            if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

fn parse_json_account_obj(obj: &serde_json::Map<String, Value>, idx: usize) -> ParsedAccountImportItem {
    let token_obj = obj.get("token").and_then(Value::as_object);
    let rt = json_str_any(obj, &["refresh_token", "refreshToken", "rt"])
        .or_else(|| token_obj.and_then(|t| json_str_any(t, &["refresh_token", "refreshToken", "rt"])));
    let email = json_str_any(obj, &["email", "account", "username", "mail"]);
    let password = json_str_any(obj, &["password", "accountPassword", "account_password", "pwd", "pass"]);
    let recovery = json_str_any(
        obj,
        &["recovery_email", "recoveryEmail", "backup_email", "backupEmail", "assist_email", "assistEmail"],
    );
    let raw_totp = json_str_any(
        obj,
        &[
            "two_factor_secret",
            "twoFactorSecret",
            "two_factor",
            "twoFactor",
            "totp_secret",
            "totpSecret",
            "totp",
            "2fa",
            "two_fa",
            "twoFa",
            "fa2",
            "otp_secret",
            "otpSecret",
            "mfa_secret",
            "mfaSecret",
            "secret",
        ],
    );
    let totp = raw_totp.and_then(|s| normalize_totp_secret(&s).ok().or(Some(s)));
    let label = json_str_any(obj, &["label", "name", "remark", "note"]);
    let pending_oauth = obj
        .get("pending_oauth")
        .or_else(|| obj.get("pendingOauth"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let valid = rt.as_deref().is_some_and(looks_like_refresh_token);
    ParsedAccountImportItem {
        line_number: idx + 1,
        email,
        refresh_token: rt,
        account_password: password,
        recovery_email: recovery,
        totp_secret: totp,
        label,
        valid,
        error: if valid {
            None
        } else if pending_oauth {
            Some("该条目处于 pending_oauth 待授权状态，尚无 Refresh Token（已跳过）".to_string())
        } else {
            Some("JSON 条目缺少有效的 Refresh Token（须以 1// 开头）".to_string())
        },
    }
}

/// 智能解析用户粘贴的单条或批量导入内容（支持纯 RT / 分隔文本 / Cockpit Tools JSON）
pub fn parse_account_import_batch(raw: &str) -> Vec<ParsedAccountImportItem> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 优先尝试 JSON 数组、单对象或 Cockpit Tools 包装格式 { accounts: [...] }
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if let Some(arr) = val.as_array() {
                return arr
                    .iter()
                    .enumerate()
                    .filter_map(|(i, v)| v.as_object().map(|o| parse_json_account_obj(o, i)))
                    .collect();
            }
            if let Some(obj) = val.as_object() {
                if let Some(arr) = obj.get("accounts").and_then(Value::as_array) {
                    return arr
                        .iter()
                        .enumerate()
                        .filter_map(|(i, v)| v.as_object().map(|o| parse_json_account_obj(o, i)))
                        .collect();
                }
                return vec![parse_json_account_obj(obj, 0)];
            }
        }
    }

    let mut items = Vec::new();
    for (idx, line_raw) in raw.lines().enumerate() {
        let line = line_raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let line_no = idx + 1;

        if looks_like_refresh_token(line) {
            items.push(ParsedAccountImportItem {
                line_number: line_no,
                email: None,
                refresh_token: Some(line.to_string()),
                account_password: None,
                recovery_email: None,
                totp_secret: None,
                label: None,
                valid: true,
                error: None,
            });
            continue;
        }

        // 选择分隔符（按常见号商导出优先级：---- > | > \t > 仅在含 1// 时兼容 :）
        let parts: Vec<String> = if line.contains("----") {
            line.split("----").map(|s| s.trim().to_string()).collect()
        } else if line.contains('|') {
            line.split('|').map(|s| s.trim().to_string()).collect()
        } else if line.contains('\t') {
            line.split('\t').map(|s| s.trim().to_string()).collect()
        } else if let Some(rt_pos) = line.find("1//") {
            let left = line[..rt_pos]
                .trim()
                .trim_end_matches(|c| c == ':' || c == ',' || c == ';');
            let right = line[rt_pos..].trim();
            if left.is_empty() {
                vec![right.to_string()]
            } else {
                vec![left.to_string(), right.to_string()]
            }
        } else {
            vec![line.to_string()]
        };

        // 第一步：先精准剥离明确格式字段（1// RT 与 otpauth:// TOTP）
        let mut rt: Option<String> = None;
        let mut totp: Option<String> = None;
        let mut remaining: Vec<String> = Vec::new();

        for seg in parts {
            let s = seg.trim();
            if s.is_empty() {
                continue;
            }
            if rt.is_none() && looks_like_refresh_token(s) {
                rt = Some(s.to_string());
                continue;
            }
            if totp.is_none()
                && (s.to_ascii_lowercase().starts_with("otpauth://")
                    || s.to_ascii_lowercase().starts_with("2fa:")
                    || s.to_ascii_lowercase().starts_with("totp:"))
            {
                if let Ok(norm) = normalize_totp_secret(s) {
                    totp = Some(norm);
                    continue;
                }
            }
            remaining.push(s.to_string());
        }

        // 第二步：对剩余列执行位置感知映射 [email, password, recovery_email, totp_secret]
        let mut email: Option<String> = None;
        let mut password: Option<String> = None;
        let mut recovery_email: Option<String> = None;
        let mut label: Option<String> = None;

        if let Some(first) = remaining.first() {
            if looks_like_email(first) {
                email = Some(first.clone());
                let rest = &remaining[1..];
                match rest.len() {
                    0 => {}
                    1 => {
                        let v = &rest[0];
                        if looks_like_email(v) {
                            recovery_email = Some(v.clone());
                        } else if totp.is_none() && looks_like_totp_candidate(v) {
                            totp = normalize_totp_secret(v).ok();
                        } else {
                            password = Some(v.clone());
                        }
                    }
                    2 => {
                        password = Some(rest[0].clone());
                        let second = &rest[1];
                        if looks_like_email(second) {
                            recovery_email = Some(second.clone());
                        } else if totp.is_none() && looks_like_totp_candidate(second) {
                            totp = normalize_totp_secret(second).ok();
                        } else {
                            label = Some(second.clone());
                        }
                    }
                    _ => {
                        password = Some(rest[0].clone());
                        if looks_like_email(&rest[1]) {
                            recovery_email = Some(rest[1].clone());
                            if totp.is_none() {
                                totp = normalize_totp_secret(&rest[2])
                                    .ok()
                                    .or_else(|| Some(rest[2].clone()));
                            }
                            if rest.len() > 3 {
                                label = Some(rest[3].clone());
                            }
                        } else {
                            if totp.is_none() && looks_like_totp_candidate(&rest[1]) {
                                totp = normalize_totp_secret(&rest[1]).ok();
                                if looks_like_email(&rest[2]) {
                                    recovery_email = Some(rest[2].clone());
                                } else {
                                    label = Some(rest[2].clone());
                                }
                            } else {
                                recovery_email = Some(rest[1].clone());
                                if totp.is_none() {
                                    totp = normalize_totp_secret(&rest[2])
                                        .ok()
                                        .or_else(|| Some(rest[2].clone()));
                                }
                            }
                        }
                    }
                }
            } else {
                // 没有邮箱头列时，若剩 1 列当作备注
                label = Some(first.clone());
            }
        }

        let valid = rt.is_some();
        let error = if valid {
            None
        } else if email.is_some() {
            Some("已识别账号凭据，但缺少 Refresh Token（1//...）；请补充 RT 或通过 OAuth 授权登录后再关联该密码/2FA".to_string())
        } else {
            Some("未检测到有效的 Refresh Token（须以 1// 开头）".to_string())
        };

        items.push(ParsedAccountImportItem {
            line_number: line_no,
            email,
            refresh_token: rt,
            account_password: password,
            recovery_email,
            totp_secret: totp,
            label,
            valid,
            error,
        });
    }
    items
}

// ==================== 3. Antigravity 2.x/1.x 凭据读写与 JWT 邮箱解码 ====================

/// 无网解码 Google id_token JWT payload，提取 (email, display_name)
pub fn decode_jwt_email_unverified(id_token: &str) -> Option<(String, Option<String>)> {
    let mut parts = id_token.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let bytes = BASE64_URL.decode(payload_b64).ok()?;
    let val: Value = serde_json::from_slice(&bytes).ok()?;
    let email = val
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let name = val
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some((email, name))
}

/// 无网解码 Google id_token JWT 的 aud 字段（用于精确锁定本机 Antigravity 的 OAuth client_id）
pub fn decode_jwt_aud_unverified(id_token: &str) -> Option<String> {
    let mut parts = id_token.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let bytes = BASE64_URL.decode(payload_b64).ok()?;
    let val: Value = serde_json::from_slice(&bytes).ok()?;
    val.get("aud")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.ends_with(".apps.googleusercontent.com"))
        .map(str::to_string)
}

/// 构造 Antigravity 2.x 统一 UTF-8 JSON 凭据字节；若超出 max_bytes（Windows 2500 B）自动省略 id_token 瘦身
pub fn build_antigravity_credential_payload(
    bundle: &AntigravityTokenBundle,
    max_bytes: Option<usize>,
) -> Result<Vec<u8>, String> {
    build_antigravity_credential_payload_ext(bundle, max_bytes, false)
}

/// 构造 Antigravity 凭据字节（`unified = true` 时附加 `"unified": true` 以匹配新版 Go `codeassistclient` 统一会话结构）
pub fn build_antigravity_credential_payload_ext(
    bundle: &AntigravityTokenBundle,
    max_bytes: Option<usize>,
    unified: bool,
) -> Result<Vec<u8>, String> {
    let expiry_str = if !bundle.expiry.trim().is_empty() {
        bundle.expiry.clone()
    } else if bundle.expiry_timestamp > 0 {
        DateTime::<Utc>::from_timestamp(bundle.expiry_timestamp, 0)
            .unwrap_or_else(|| Utc::now() + ChronoDuration::minutes(55))
            .to_rfc3339()
    } else {
        (Utc::now() + ChronoDuration::minutes(55)).to_rfc3339()
    };

    let mut obj = serde_json::Map::new();
    obj.insert(
        "token".to_string(),
        json!({
            "access_token": bundle.access_token,
            "token_type": if bundle.token_type.trim().is_empty() { "Bearer" } else { &bundle.token_type },
            "refresh_token": bundle.refresh_token,
            "expiry": expiry_str,
        }),
    );
    obj.insert("auth_method".to_string(), Value::String("consumer".to_string()));
    if unified {
        obj.insert("unified".to_string(), Value::Bool(true));
    }
    let email_hint = bundle
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.contains('@') && !s.ends_with("@antigravity.local"))
        .map(str::to_string)
        .or_else(|| {
            bundle
                .id_token
                .as_deref()
                .and_then(decode_jwt_email_unverified)
                .map(|(e, _)| e)
        });
    if let Some(em) = email_hint {
        obj.insert("id_token_email".to_string(), Value::String(em));
    }
    if let Some(ref idt) = bundle.id_token {
        if !idt.trim().is_empty() {
            obj.insert("id_token".to_string(), Value::String(idt.clone()));
        }
    }

    let mut bytes = serde_json::to_vec(&Value::Object(obj.clone()))
        .map_err(|e| format!("序列化 Antigravity 凭据 JSON 失败: {e}"))?;

    if let Some(limit) = max_bytes {
        if bytes.len() > limit && obj.contains_key("id_token") {
            obj.remove("id_token");
            bytes = serde_json::to_vec(&Value::Object(obj))
                .map_err(|e| format!("序列化精简版 Antigravity 凭据失败: {e}"))?;
        }
        if bytes.len() > limit {
            return Err(format!(
                "Antigravity 凭据体积 ({} 字节) 超出系统安全上限 ({limit} 字节)",
                bytes.len()
            ));
        }
    }
    Ok(bytes)
}

/// 解析 Antigravity 2.x 凭据（兼容纯 UTF-8 JSON、go-keyring-base64: 前缀及 UTF-16LE）
pub fn parse_antigravity_credential_payload(raw: &[u8]) -> Result<AntigravityTokenBundle, String> {
    let decoded_utf8: Vec<u8> = if raw.len() >= 4 && raw.len() % 2 == 0 && raw[1] == 0 && raw[3] == 0 {
        let u16s: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
            .trim_end_matches('\0')
            .as_bytes()
            .to_vec()
    } else {
        raw.to_vec()
    };
    let json_bytes = if let Ok(s) = std::str::from_utf8(&decoded_utf8) {
        let trimmed = s.trim();
        if let Some(b64) = trimmed.strip_prefix("go-keyring-base64:") {
            BASE64
                .decode(b64.trim())
                .map_err(|e| format!("解码 go-keyring-base64 凭据失败: {e}"))?
        } else {
            trimmed.as_bytes().to_vec()
        }
    } else {
        decoded_utf8
    };

    let val: Value = serde_json::from_slice(&json_bytes)
        .map_err(|e| format!("解析 Antigravity 凭据 JSON 失败: {e}"))?;
    let tok = val
        .get("token")
        .and_then(Value::as_object)
        .ok_or_else(|| "Antigravity 凭据缺少 token 对象".to_string())?;

    let refresh_token = tok
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Antigravity 凭据缺少 refresh_token".to_string())?
        .to_string();
    let access_token = tok
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let token_type = tok
        .get("token_type")
        .and_then(Value::as_str)
        .unwrap_or("Bearer")
        .to_string();
    let expiry = tok
        .get("expiry")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let expiry_timestamp = DateTime::parse_from_rfc3339(&expiry)
        .map(|dt| dt.timestamp())
        .unwrap_or(0);
    let id_token = val
        .get("id_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let email = val
        .get("id_token_email")
        .or_else(|| val.get("email"))
        .or_else(|| val.get("user_email"))
        .or_else(|| tok.get("email"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.contains('@'))
        .map(str::to_string)
        .or_else(|| {
            id_token
                .as_deref()
                .and_then(decode_jwt_email_unverified)
                .map(|(e, _)| e)
        });

    Ok(AntigravityTokenBundle {
        access_token,
        token_type,
        refresh_token,
        expiry,
        expiry_timestamp,
        id_token,
        email,
    })
}

fn reject_symlink(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("安全拦截：拒绝读写符号链接 {}", path.display()),
                ));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("安全拦截：拒绝读写重解析点 {}", path.display()),
                    ));
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn write_file_atomic_private(target: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    reject_symlink(target)?;
    let tmp = PathBuf::from(format!("{}.aph.tmp", target.display()));
    reject_symlink(&tmp)?;
    fs::write(&tmp, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, target)?;
    Ok(())
}

#[cfg(windows)]
fn read_windows_credential_utf8(target_name: &str) -> Result<Option<Vec<u8>>, String> {
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };

    let wide_target: Vec<u16> = target_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe { CredReadW(wide_target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
    if ok == 0 || cred_ptr.is_null() {
        return Ok(None);
    }
    let bytes = unsafe {
        let cred = &*cred_ptr;
        let len = cred.CredentialBlobSize as usize;
        let slice = if len > 0 && !cred.CredentialBlob.is_null() {
            std::slice::from_raw_parts(cred.CredentialBlob, len).to_vec()
        } else {
            Vec::new()
        };
        CredFree(cred_ptr as *const core::ffi::c_void);
        slice
    };
    if bytes.is_empty() {
        Ok(None)
    } else {
        Ok(Some(bytes))
    }
}

#[cfg(windows)]
fn write_windows_credential_utf8(
    target_name: &str,
    user_name: &str,
    blob: &[u8],
) -> Result<(), String> {
    use windows_sys::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    if blob.len() > 2560 {
        return Err(format!(
            "Windows Credential Manager 凭据超出 2560 字节上限 ({})",
            blob.len()
        ));
    }

    let mut wide_target: Vec<u16> = target_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut wide_user: Vec<u16> = user_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut blob_buf = blob.to_vec();

    let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
    cred.Type = CRED_TYPE_GENERIC;
    cred.TargetName = wide_target.as_mut_ptr();
    cred.UserName = wide_user.as_mut_ptr();
    cred.CredentialBlobSize = blob_buf.len() as u32;
    cred.CredentialBlob = blob_buf.as_mut_ptr();
    cred.Persist = CRED_PERSIST_LOCAL_MACHINE;

    let ok = unsafe { CredWriteW(&cred, 0) };
    if ok == 0 {
        let err = io::Error::last_os_error();
        return Err(format!("写入 Windows Credential Manager 失败: {err}"));
    }
    Ok(())
}

/// 构造安全的 macOS `/usr/bin/security -i` 交互式标准输入命令（杜绝明文 Secret 暴露于 `ps aux` 进程参数）
pub fn format_macos_security_add_password_stdin(
    service: &str,
    account: &str,
    secret: &str,
) -> Result<String, String> {
    for (label, val) in [("service", service), ("account", account), ("secret", secret)] {
        if val.contains('\n') || val.contains('\r') || val.contains('\0') {
            return Err(format!("macOS Keychain 参数 {label} 包含非法控制字符"));
        }
    }
    let esc = |s: &str| {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for ch in s.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                _ => out.push(ch),
            }
        }
        out.push('"');
        out
    };
    Ok(format!(
        "add-generic-password -U -s {} -a {} -w {}\n",
        esc(service),
        esc(account),
        esc(secret)
    ))
}

#[cfg(target_os = "macos")]
pub(crate) fn write_macos_keychain_secret(
    service: &str,
    account: &str,
    secret: &str,
) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let cmd_line = format_macos_security_add_password_stdin(service, account, secret)?;
    let mut child = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动 macOS security 交互进程失败: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(cmd_line.as_bytes())
            .map_err(|e| format!("写入 macOS security 标准输入失败: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("等待 macOS security 退出失败: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("写入 macOS Keychain 返回非零状态: {}", stderr.trim()));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn read_macos_keychain_utf8_account(account: &str) -> Result<Option<Vec<u8>>, String> {
    let output = std::process::Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-s",
            AGY_KEYRING_SERVICE_MAC,
            "-a",
            account,
            "-w",
        ])
        .output()
        .map_err(|e| format!("读取 macOS Keychain 失败: {e}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if raw.is_empty() {
        return Ok(None);
    }
    if let Some(b64) = raw.strip_prefix("go-keyring-base64:") {
        let decoded = BASE64
            .decode(b64)
            .map_err(|e| format!("解码 macOS Keychain Base64 凭据失败: {e}"))?;
        Ok(Some(decoded))
    } else {
        Ok(Some(raw.into_bytes()))
    }
}

#[cfg(target_os = "macos")]
fn write_macos_keychain_utf8_account(account: &str, blob: &[u8]) -> Result<(), String> {
    let encoded = format!("go-keyring-base64:{}", BASE64.encode(blob));
    write_macos_keychain_secret(AGY_KEYRING_SERVICE_MAC, account, &encoded)
}

/// 读取本机当前 Antigravity 2.x/新版 Unified 激活凭据（优先系统凭据库 Unified -> Legacy，回退本地文件 Unified -> Legacy）
pub fn read_local_antigravity_credential(
    custom_home_dir: Option<&Path>,
    read_system_keyring: bool,
) -> Result<Option<AntigravityTokenBundle>, String> {
    if read_system_keyring {
        #[cfg(windows)]
        {
            for target in [AGY_KEYRING_TARGET_UNIFIED_WIN, AGY_KEYRING_TARGET_WIN] {
                if let Ok(Some(bytes)) = read_windows_credential_utf8(target) {
                    if let Ok(bundle) = parse_antigravity_credential_payload(&bytes) {
                        return Ok(Some(bundle));
                    }
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            for account in [AGY_KEYRING_USER_UNIFIED, AGY_KEYRING_USER] {
                if let Ok(Some(bytes)) = read_macos_keychain_utf8_account(account) {
                    if let Ok(bundle) = parse_antigravity_credential_payload(&bytes) {
                        return Ok(Some(bundle));
                    }
                }
            }
        }
    }

    let home = custom_home_dir
        .map(Path::to_path_buf)
        .or_else(dirs::home_dir)
        .ok_or_else(|| "无法定位用户主目录".to_string())?;
    let gemini_dir = home.join(".gemini");
    for file_name in [
        "jetski-standalone-oauth-token-unified",
        "jetski-standalone-oauth-token",
    ] {
        let fallback_path = gemini_dir.join(file_name);
        if !fallback_path.is_file() {
            continue;
        }
        reject_symlink(&fallback_path).map_err(|e| e.to_string())?;
        let bytes = fs::read(&fallback_path)
            .map_err(|e| format!("读取 {} 失败: {e}", fallback_path.display()))?;
        if let Ok(bundle) = parse_antigravity_credential_payload(&bytes) {
            return Ok(Some(bundle));
        }
    }
    Ok(None)
}

/// 原子写入 Antigravity 新版 Unified + 兼容 2.x 系统凭据 + 回退文件 + 可选 CLI / app_storage / 1.x state.vscdb 兼容层
pub fn write_local_antigravity_credential(
    bundle: &AntigravityTokenBundle,
    custom_home_dir: Option<&Path>,
    write_system_keyring: bool,
) -> Result<Vec<String>, String> {
    let max_bytes = if write_system_keyring && cfg!(windows) {
        Some(WINDOWS_CRED_MAX_BYTES)
    } else {
        None
    };
    let unified_payload = build_antigravity_credential_payload_ext(bundle, max_bytes, true)?;
    let legacy_payload = build_antigravity_credential_payload_ext(bundle, max_bytes, false)?;
    let mut written_targets = Vec::new();

    if write_system_keyring {
        #[cfg(windows)]
        {
            write_windows_credential_utf8(
                AGY_KEYRING_TARGET_UNIFIED_WIN,
                AGY_KEYRING_USER_UNIFIED,
                &unified_payload,
            )?;
            written_targets
                .push("Windows Credential Manager (gemini:antigravity-unified)".to_string());
            write_windows_credential_utf8(
                AGY_KEYRING_TARGET_WIN,
                AGY_KEYRING_USER,
                &legacy_payload,
            )?;
            written_targets.push("Windows Credential Manager (gemini:antigravity)".to_string());
        }
        #[cfg(target_os = "macos")]
        {
            write_macos_keychain_utf8_account(AGY_KEYRING_USER_UNIFIED, &unified_payload)?;
            written_targets.push("macOS Keychain (gemini/antigravity-unified)".to_string());
            write_macos_keychain_utf8_account(AGY_KEYRING_USER, &legacy_payload)?;
            written_targets.push("macOS Keychain (gemini/antigravity)".to_string());
        }
    }

    let home = custom_home_dir
        .map(Path::to_path_buf)
        .or_else(dirs::home_dir)
        .ok_or_else(|| "无法定位用户主目录".to_string())?;
    let gemini_dir = home.join(".gemini");
    let jetski_path = gemini_dir.join("jetski-standalone-oauth-token");
    write_file_atomic_private(&jetski_path, &legacy_payload)
        .map_err(|e| format!("写入 {} 失败: {e}", jetski_path.display()))?;
    written_targets.push("~/.gemini/jetski-standalone-oauth-token".to_string());

    let unified_session_flag = gemini_dir.join("antigravity-unified-session");
    let jetski_unified_path = gemini_dir.join("jetski-standalone-oauth-token-unified");
    let agy_data_dir = gemini_dir.join("antigravity");
    if write_system_keyring
        || unified_session_flag.exists()
        || jetski_unified_path.is_file()
        || agy_data_dir.is_dir()
    {
        write_file_atomic_private(&jetski_unified_path, &unified_payload)
            .map_err(|e| format!("写入 {} 失败: {e}", jetski_unified_path.display()))?;
        written_targets.push("~/.gemini/jetski-standalone-oauth-token-unified".to_string());
        if agy_data_dir.is_dir() && !unified_session_flag.exists() {
            let _ = write_file_atomic_private(&unified_session_flag, b"");
        }
    }

    let cli_dir = gemini_dir.join("antigravity-cli");
    if cli_dir.is_dir() {
        let cli_token_path = cli_dir.join("antigravity-oauth-token");
        write_file_atomic_private(&cli_token_path, &legacy_payload)
            .map_err(|e| format!("写入 {} 失败: {e}", cli_token_path.display()))?;
        written_targets.push("~/.gemini/antigravity-cli/antigravity-oauth-token".to_string());
    }

    // 向下兼容旧版 Antigravity 1.x state.vscdb，并同步新版 app_storage.json 中的登录邮箱提示
    if write_system_keyring {
        if let Some(updated_storage) = try_sync_app_storage_login_hint_if_present(bundle) {
            written_targets.push(updated_storage);
        }
        if let Some(updated_db) = try_sync_legacy_vscdb_if_present(bundle) {
            written_targets.push(updated_db);
        }
    }

    Ok(written_targets)
}

/// 仅当 Antigravity `app_storage.json` 真实存在且已含 `agy.onboarding.lastLoginUsername` 键时原地同步邮箱显示提示
fn try_sync_app_storage_login_hint_if_present(bundle: &AntigravityTokenBundle) -> Option<String> {
    let email = bundle
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.contains('@') && !s.ends_with(".local"))
        .map(str::to_string)
        .or_else(|| {
            bundle
                .id_token
                .as_deref()
                .and_then(decode_jwt_email_unverified)
                .map(|(e, _)| e)
                .filter(|s| !s.is_empty() && !s.ends_with(".local"))
        })?;

    let mut candidates = Vec::new();
    #[cfg(windows)]
    if let Some(roaming) = dirs::config_dir() {
        candidates.push(roaming.join("Antigravity").join("app_storage.json"));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        candidates.push(
            home.join("Library")
                .join("Application Support")
                .join("Antigravity")
                .join("app_storage.json"),
        );
    }

    for storage_path in candidates {
        if !storage_path.is_file() || reject_symlink(&storage_path).is_err() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&storage_path) else {
            continue;
        };
        let Ok(mut val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(obj) = val.as_object_mut() else {
            continue;
        };
        if !obj.contains_key("agy.onboarding.lastLoginUsername") {
            continue;
        }
        obj.insert(
            "agy.onboarding.lastLoginUsername".to_string(),
            Value::String(email.clone()),
        );
        if let Ok(updated_bytes) = serde_json::to_vec(&val) {
            if write_file_atomic_private(&storage_path, &updated_bytes).is_ok() {
                return Some(format!("app_storage.json ({})", storage_path.display()));
            }
        }
    }
    None
}

fn try_sync_legacy_vscdb_if_present(bundle: &AntigravityTokenBundle) -> Option<String> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    if let Some(roaming) = dirs::config_dir() {
        candidates.push(roaming.join("Antigravity IDE").join("User").join("globalStorage").join("state.vscdb"));
        candidates.push(roaming.join("Antigravity").join("User").join("globalStorage").join("state.vscdb"));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        let app_sup = home.join("Library").join("Application Support");
        candidates.push(app_sup.join("Antigravity IDE").join("User").join("globalStorage").join("state.vscdb"));
        candidates.push(app_sup.join("Antigravity").join("User").join("globalStorage").join("state.vscdb"));
    }

    for db_path in candidates {
        if !db_path.is_file() {
            continue;
        }
        let Ok(conn) = rusqlite::Connection::open(&db_path) else {
            continue;
        };
        let payload = json!({
            "accessToken": bundle.access_token,
            "refreshToken": bundle.refresh_token,
            "expiryTimestamp": bundle.expiry_timestamp,
            "tokenType": bundle.token_type,
        });
        let Ok(payload_str) = serde_json::to_string(&payload) else {
            continue;
        };
        if conn
            .execute(
                "INSERT OR REPLACE INTO ItemTable (key, value) VALUES (?1, ?2)",
                rusqlite::params!["antigravityUnifiedStateSync.oauthToken", payload_str],
            )
            .is_ok()
        {
            return Some(format!("legacy state.vscdb ({})", db_path.display()));
        }
    }
    None
}

// ==================== 4. 物理网卡 + 独立节点隔离 Google OAuth 2.0 客户端 ====================

/// 解析 Antigravity OAuth Client 配置（优先用户加密配置 > 环境变量 > 本机安装目录自动发现，源码零明文 Secret）
pub fn resolve_oauth_client_config(
    pref_client_id: Option<&str>,
    pref_client_secret: Option<&str>,
) -> Result<OAuthClientConfig, OAuthError> {
    let configs = resolve_oauth_client_candidates(pref_client_id, pref_client_secret, None)?;
    Ok(configs.into_iter().next().unwrap())
}

/// 返回按优先级排序的 OAuth Client 候选列表（用户自定义 > 环境变量 > 本机已安装 Antigravity 自动探测）
pub fn resolve_oauth_client_candidates(
    pref_client_id: Option<&str>,
    pref_client_secret: Option<&str>,
    custom_exe_path: Option<&str>,
) -> Result<Vec<OAuthClientConfig>, OAuthError> {
    let env_id = std::env::var("APH_AGY_OAUTH_CLIENT_ID").ok();
    let env_sec = std::env::var("APH_AGY_OAUTH_CLIENT_SECRET").ok();

    let id = pref_client_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| env_id.filter(|s| !s.trim().is_empty()));
    let secret = pref_client_secret
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| env_sec.filter(|s| !s.trim().is_empty()));

    let mut pairs = Vec::new();
    if let (Some(cid), Some(csec)) = (id, secret) {
        pairs.push(OAuthClientConfig {
            client_id: cid,
            client_secret: csec,
            token_endpoint_override: None,
            userinfo_endpoint_override: None,
        });
    }

    if let Some(found) = discover_local_antigravity_oauth_candidates(custom_exe_path) {
        for cid in &found.client_ids {
            for csec in &found.client_secrets {
                if !pairs
                    .iter()
                    .any(|p| p.client_id == *cid && p.client_secret == *csec)
                {
                    pairs.push(OAuthClientConfig {
                        client_id: cid.clone(),
                        client_secret: csec.clone(),
                        token_endpoint_override: None,
                        userinfo_endpoint_override: None,
                    });
                }
            }
        }
    }
    if !pairs.is_empty() {
        return Ok(pairs);
    }

    Err(OAuthError::ConfigMissing(
        "未在本机检测到已安装的 Antigravity 客户端，请先安装 Antigravity 或在「系统设置 → 高级选项」中填写自定义 OAuth 凭据。".to_string(),
    ))
}

static DISCOVERED_OAUTH_CACHE: once_cell::sync::Lazy<std::sync::Mutex<Option<DiscoveredOAuthCandidates>>> =
    once_cell::sync::Lazy::new(|| std::sync::Mutex::new(None));

struct CachedGeminiInstallScan {
    custom_exe_key: Option<String>,
    pairs: Vec<(String, String)>,
    scanned_at: std::time::Instant,
}

static GEMINI_CLI_INSTALL_SCAN_CACHE: once_cell::sync::Lazy<
    std::sync::Mutex<Option<CachedGeminiInstallScan>>,
> = once_cell::sync::Lazy::new(|| std::sync::Mutex::new(None));

/// 读取本地显式 Google OAuth Client JSON（兼容平铺字段与 Google Cloud Console `installed`/`web` 包装格式）
fn read_google_oauth_client_json(path: &Path) -> Option<(String, String)> {
    let raw = fs::read_to_string(path).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    let extract = |obj: &Value| -> Option<(String, String)> {
        let cid = obj
            .get("client_id")
            .or_else(|| obj.get("clientId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let csec = obj
            .get("client_secret")
            .or_else(|| obj.get("clientSecret"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some((cid.to_string(), csec.to_string()))
    };
    extract(&val)
        .or_else(|| val.get("installed").and_then(extract))
        .or_else(|| val.get("web").and_then(extract))
}

/// 将匹配指定 `client_id`（例如 JWT `id_token` 解码出的 `aud`）的 OAuth 候选稳定提升至队首
pub fn prioritize_oauth_candidates_by_client_id(
    list: &mut Vec<OAuthClientConfig>,
    preferred_client_id: Option<&str>,
) {
    let Some(target) = preferred_client_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let mut matched = Vec::new();
    let mut rest = Vec::new();
    for cfg in list.drain(..) {
        if cfg.client_id == target {
            matched.push(cfg);
        } else {
            rest.push(cfg);
        }
    }
    list.extend(matched);
    list.extend(rest);
}

/// 仅扫描已安装 Antigravity 本地文件（流式分块读取，不占大内存），免除普通用户手动填写 Client ID/Secret
pub fn discover_local_antigravity_oauth_candidates(
    custom_exe_path: Option<&str>,
) -> Option<DiscoveredOAuthCandidates> {
    if let Ok(guard) = DISCOVERED_OAUTH_CACHE.lock() {
        if let Some(ref cached) = *guard {
            return Some(cached.clone());
        }
    }

    // 1. 仅检查 Antigravity 专属显式 JSON 文件（~/.gemini/oauth_client.json 归 Gemini CLI 专用，避免跨平台串号与笛卡尔积错配）
    if let Some(home) = dirs::home_dir() {
        if let Some((id, sec)) =
            read_google_oauth_client_json(&home.join(".agent-proxy-hub").join("agy_oauth_client.json"))
        {
            let res = DiscoveredOAuthCandidates {
                client_ids: vec![id],
                client_secrets: vec![sec],
                source_label: "本地 agy_oauth_client.json".to_string(),
            };
            if let Ok(mut g) = DISCOVERED_OAUTH_CACHE.lock() {
                *g = Some(res.clone());
            }
            return Some(res);
        }
    }

    // 2. 定位本机已安装的 Antigravity 资源目录
    let mut base_dirs: Vec<PathBuf> = Vec::new();
    if let Some(custom) = custom_exe_path.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(parent) = Path::new(custom).parent() {
            base_dirs.push(parent.to_path_buf());
        }
    }
    #[cfg(windows)]
    {
        if let Some(local) = dirs::data_local_dir() {
            base_dirs.push(local.join("Programs").join("Antigravity"));
            base_dirs.push(local.join("Antigravity"));
        }
        if let Ok(pf) = std::env::var("ProgramFiles") {
            base_dirs.push(PathBuf::from(pf).join("Antigravity"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        base_dirs.push(PathBuf::from("/Applications/Antigravity.app/Contents"));
        if let Some(home) = dirs::home_dir() {
            base_dirs.push(home.join("Applications/Antigravity.app/Contents"));
        }
    }

    let mut client_ids: Vec<String> = Vec::new();
    let mut client_secrets: Vec<String> = Vec::new();

    // 若本机已有登录凭据且含 id_token，优先锁定其 aud 作为第一候选 client_id
    if let Ok(Some(local_bundle)) = read_local_antigravity_credential(None, true) {
        if let Some(aud) = local_bundle
            .id_token
            .as_deref()
            .and_then(decode_jwt_aud_unverified)
        {
            client_ids.push(aud);
        }
    }

    let mut matched_install = false;
    for dir in base_dirs {
        let res_dir = if dir.join("resources").is_dir() {
            dir.join("resources")
        } else if dir.join("Resources").is_dir() {
            dir.join("Resources")
        } else {
            continue;
        };

        let asar = res_dir.join("app.asar");
        if asar.is_file() {
            let (ids, secs) = scan_file_for_google_oauth_tokens(&asar);
            for id in ids {
                if !client_ids.contains(&id) {
                    client_ids.push(id);
                }
            }
            for sec in secs {
                if !client_secrets.contains(&sec) {
                    client_secrets.push(sec);
                }
            }
            matched_install = true;
        }

        let ls_candidates = [
            res_dir.join("bin").join("language_server.exe"),
            res_dir.join("bin").join("language_server"),
            res_dir.join("bin").join("language_server_macos_arm"),
        ];
        for ls_bin in ls_candidates {
            if ls_bin.is_file() {
                let (ids, secs) = scan_file_for_google_oauth_tokens(&ls_bin);
                for id in ids {
                    if !client_ids.contains(&id) {
                        client_ids.push(id);
                    }
                }
                for sec in secs {
                    if !client_secrets.contains(&sec) {
                        client_secrets.push(sec);
                    }
                }
                matched_install = true;
                break;
            }
        }
        if matched_install && !client_ids.is_empty() && !client_secrets.is_empty() {
            break;
        }
    }

    if client_ids.is_empty() || client_secrets.is_empty() {
        return None;
    }

    // 限制候选规模防误扫（保留足够容量覆盖 app.asar + language_server 中的全部 OAuth 客户端）
    client_ids.truncate(6);
    client_secrets.truncate(6);

    let res = DiscoveredOAuthCandidates {
        client_ids,
        client_secrets,
        source_label: "已自动适配本机 Antigravity 客户端".to_string(),
    };
    if let Ok(mut g) = DISCOVERED_OAUTH_CACHE.lock() {
        *g = Some(res.clone());
    }
    Some(res)
}

fn push_unique_path(list: &mut Vec<PathBuf>, p: PathBuf, max_len: usize) {
    if list.len() >= max_len {
        return;
    }
    if !list.iter().any(|x| x == &p) {
        list.push(p);
    }
}

/// 按规范化真实路径去重追加（解决 Windows `\\?\` 前缀重复与 pnpm 符号链接重复问题）
fn push_unique_canonical_path(list: &mut Vec<PathBuf>, p: PathBuf, max_len: usize) {
    if list.len() >= max_len {
        return;
    }
    let norm = fs::canonicalize(&p).unwrap_or(p);
    if !list.iter().any(|x| x == &norm) {
        list.push(norm);
    }
}

/// 从 shim 文本提取包含 `@google/gemini-cli` 或 `@google/gemini-cli-core` 的所有路径片段（支持 Windows 含空格引号路径与多种基目录变量前缀）
fn extract_shim_gemini_pkg_dirs(text: &str, parent: &Path) -> Vec<PathBuf> {
    const MARKERS: &[&str] = &[
        "node_modules\\@google\\gemini-cli-core",
        "node_modules/@google/gemini-cli-core",
        "node_modules\\@google\\gemini-cli",
        "node_modules/@google/gemini-cli",
        "@google\\gemini-cli-core",
        "@google/gemini-cli-core",
        "@google\\gemini-cli",
        "@google/gemini-cli",
    ];
    let mut found = Vec::new();
    let lower_text = text.to_ascii_lowercase();

    for marker in MARKERS {
        let mut search_from = 0usize;
        while let Some(rel_idx) = lower_text[search_from..].find(marker) {
            let idx = search_from + rel_idx;
            let end_idx = idx + marker.len();
            search_from = end_idx;

            // 校验边界字符，避免 `@google/gemini-cli` 误截断 `@google/gemini-cli-core`
            let at_boundary = text[end_idx..]
                .chars()
                .next()
                .is_none_or(|c| matches!(c, '/' | '\\' | '"' | '\'') || c.is_whitespace());
            if !at_boundary {
                continue;
            }

            let line_start = text[..idx].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let before_in_line = &text[line_start..idx];
            let after_in_line = match text[end_idx..].find(['\r', '\n']) {
                Some(off) => &text[end_idx..end_idx + off],
                None => &text[end_idx..],
            };

            let mut extracted: Option<&str> = None;
            for q in ['"', '\''] {
                let quote_count_before = before_in_line.chars().filter(|&c| c == q).count();
                if quote_count_before % 2 == 1 {
                    if let Some(rel_q) = before_in_line.rfind(q) {
                        if after_in_line.contains(q) {
                            extracted = Some(&text[line_start + rel_q + 1..end_idx]);
                            break;
                        }
                    }
                }
            }
            let raw_segment = extracted.unwrap_or_else(|| {
                let start = before_in_line
                    .rfind(|c: char| c.is_whitespace() || c == '"' || c == '\'')
                    .map(|i| line_start + i + 1)
                    .unwrap_or(line_start);
                &text[start..end_idx]
            });

            let mut candidate = raw_segment.trim();
            loop {
                let low = candidate.to_ascii_lowercase();
                let stripped = if low.starts_with("%~dp0\\") || low.starts_with("%~dp0/") {
                    Some(&candidate[6..])
                } else if low.starts_with("%dp0%\\") || low.starts_with("%dp0%/") {
                    Some(&candidate[6..])
                } else if low.starts_with("$basedir/") || low.starts_with("$basedir\\") {
                    Some(&candidate[9..])
                } else if low.starts_with("${basedir}/") || low.starts_with("${basedir}\\") {
                    Some(&candidate[11..])
                } else if low.starts_with("$psscriptroot/") || low.starts_with("$psscriptroot\\") {
                    Some(&candidate[14..])
                } else {
                    None
                };
                match stripped {
                    Some(rest) => candidate = rest.trim_start_matches(['\\', '/']),
                    None => break,
                }
            }

            if candidate.is_empty() {
                continue;
            }
            let cand_path = Path::new(candidate);
            let resolved = if cand_path.is_absolute() {
                cand_path.to_path_buf()
            } else {
                parent.join(cand_path)
            };
            if resolved.is_dir() {
                push_unique_path(&mut found, resolved, 24);
            }
        }
    }
    found
}

fn collect_gemini_cli_pkg_dirs_from_entry(entry: &Path, pkg_dirs: &mut Vec<PathBuf>, scan_files: &mut Vec<PathBuf>) {
    if entry.is_dir() {
        push_unique_path(pkg_dirs, entry.to_path_buf(), 24);
        push_unique_path(
            pkg_dirs,
            entry.join("node_modules").join("@google").join("gemini-cli"),
            24,
        );
        push_unique_path(
            pkg_dirs,
            entry.join("node_modules").join("@google").join("gemini-cli-core"),
            24,
        );
        return;
    }

    if !entry.is_file() {
        return;
    }

    let ext = entry
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "js" | "mjs" | "cjs") {
        push_unique_canonical_path(scan_files, entry.to_path_buf(), 16);
    }

    // 1. 解析符号链接（macOS / Linux / pnpm / Homebrew 常见）
    if let Ok(real) = fs::canonicalize(entry) {
        let real_ext = real
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(real_ext.as_str(), "js" | "mjs" | "cjs") {
            push_unique_canonical_path(scan_files, real.clone(), 16);
        }
        let mut cur = real.parent();
        for _ in 0..5 {
            let Some(dir) = cur else { break };
            if dir.join("package.json").is_file()
                || dir.join("bundle").join("gemini.js").is_file()
                || dir.join("dist").join("src").join("code_assist").join("oauth2.js").is_file()
            {
                push_unique_path(pkg_dirs, dir.to_path_buf(), 24);
            }
            cur = dir.parent();
        }
    }

    // 2. 解析 npm / pnpm / yarn 的轻量 shim（.cmd / .ps1 / 无后缀 shell wrapper）
    if let Ok(meta) = fs::metadata(entry) {
        if meta.len() <= 32 * 1024 {
            if let Ok(text) = fs::read_to_string(entry) {
                if let Some(parent) = entry.parent() {
                    let direct_pkg = parent.join("node_modules").join("@google").join("gemini-cli");
                    if direct_pkg.is_dir() {
                        push_unique_path(pkg_dirs, direct_pkg, 24);
                    }
                    let lib_pkg = parent
                        .join("..")
                        .join("lib")
                        .join("node_modules")
                        .join("@google")
                        .join("gemini-cli");
                    if lib_pkg.is_dir() {
                        push_unique_path(pkg_dirs, lib_pkg, 24);
                    }
                    for resolved in extract_shim_gemini_pkg_dirs(&text, parent) {
                        push_unique_path(pkg_dirs, resolved, 24);
                    }
                }
            }
        }
    }
}

fn collect_gemini_cli_scan_files(
    custom_exe_path: Option<&str>,
    custom_home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut pkg_dirs: Vec<PathBuf> = Vec::new();
    let mut scan_files: Vec<PathBuf> = Vec::new();

    if let Some(custom) = custom_exe_path.map(str::trim).filter(|s| !s.is_empty()) {
        collect_gemini_cli_pkg_dirs_from_entry(Path::new(custom), &mut pkg_dirs, &mut scan_files);
    }

    let resolved_home = custom_home
        .map(Path::to_path_buf)
        .or_else(dirs::home_dir);

    let mut npm_roots: Vec<PathBuf> = Vec::new();
    if let Some(ref home) = resolved_home {
        push_unique_path(&mut npm_roots, home.join(".npm-global"), 32);
        push_unique_path(&mut npm_roots, home.join(".npm-global").join("lib"), 32);
        push_unique_path(&mut npm_roots, home.join(".bun").join("install").join("global"), 32);
        push_unique_path(&mut npm_roots, home.join(".local").join("share").join("pnpm").join("global").join("5"), 32);
        push_unique_path(&mut npm_roots, home.join(".yarn").join("global"), 32);
        push_unique_path(&mut npm_roots, home.join(".volta").join("tools").join("image").join("packages").join("@google").join("gemini-cli"), 32);

        // 浅层检查 ~/.npm/_npx（支持通过 npx @google/gemini-cli 运行过的缓存，限制最多 32 个子目录）
        let npx_root = home.join(".npm").join("_npx");
        if let Ok(rd) = fs::read_dir(&npx_root) {
            for entry in rd.flatten().take(32) {
                let p = entry.path();
                if p.is_dir() {
                    let cand = p.join("node_modules").join("@google").join("gemini-cli");
                    if cand.is_dir() {
                        push_unique_path(&mut pkg_dirs, cand, 24);
                    }
                }
            }
        }
    }

    // 仅在未指定隔离 custom_home 时扫描宿主 PATH 及全局包管理器路径（保证单元测试零宿主污染）
    if custom_home.is_none() {
        for env_key in [
            "npm_config_prefix",
            "NPM_CONFIG_PREFIX",
            "PNPM_HOME",
            "BUN_INSTALL",
            "VOLTA_HOME",
            "NVM_SYMLINK",
        ] {
            if let Ok(val) = std::env::var(env_key) {
                let t = val.trim();
                if !t.is_empty() {
                    let base = PathBuf::from(t);
                    push_unique_path(&mut npm_roots, base.clone(), 32);
                    push_unique_path(&mut npm_roots, base.join("lib"), 32);
                    push_unique_path(&mut npm_roots, base.join("install").join("global"), 32);
                }
            }
        }

        #[cfg(windows)]
        {
            if let Some(roaming) = dirs::config_dir() {
                push_unique_path(&mut npm_roots, roaming.join("npm"), 32);
            }
            if let Some(local) = dirs::data_local_dir() {
                push_unique_path(&mut npm_roots, local.join("pnpm").join("global").join("5"), 32);
                push_unique_path(&mut npm_roots, local.join("Yarn").join("Data").join("global"), 32);
            }
            if let Some(ref home) = resolved_home {
                push_unique_path(
                    &mut npm_roots,
                    home.join("scoop").join("persist").join("nodejs").join("bin"),
                    32,
                );
            }
        }
        #[cfg(not(windows))]
        {
            push_unique_path(&mut npm_roots, PathBuf::from("/opt/homebrew/lib"), 32);
            push_unique_path(&mut npm_roots, PathBuf::from("/usr/local/lib"), 32);
            push_unique_path(&mut npm_roots, PathBuf::from("/usr/lib"), 32);
        }

        if let Some(path_os) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_os) {
                if dir.as_os_str().is_empty() {
                    continue;
                }
                for bin_name in ["gemini", "gemini.cmd", "gemini.ps1", "gemini.exe"] {
                    let bin_path = dir.join(bin_name);
                    if bin_path.is_file() {
                        collect_gemini_cli_pkg_dirs_from_entry(&bin_path, &mut pkg_dirs, &mut scan_files);
                    }
                }
                let direct_pkg = dir.join("node_modules").join("@google").join("gemini-cli");
                if direct_pkg.is_dir() {
                    push_unique_path(&mut pkg_dirs, direct_pkg, 24);
                }
                let parent_lib_pkg = dir
                    .join("..")
                    .join("lib")
                    .join("node_modules")
                    .join("@google")
                    .join("gemini-cli");
                if parent_lib_pkg.is_dir() {
                    push_unique_path(&mut pkg_dirs, parent_lib_pkg, 24);
                }
            }
        }
    }

    for root in npm_roots {
        for rel in [
            PathBuf::from("node_modules").join("@google").join("gemini-cli"),
            PathBuf::from("node_modules").join("@google").join("gemini-cli-core"),
            PathBuf::from("@google").join("gemini-cli"),
        ] {
            let cand = root.join(rel);
            if cand.is_dir() {
                push_unique_path(&mut pkg_dirs, cand, 24);
            }
        }
    }

    // 统一按规范化真实路径去重，既解引用 pnpm 符号链接，也避免 Windows `\\?\` 前缀导致同一文件重复扫描
    let mut expanded_pkg_dirs: Vec<PathBuf> = Vec::new();
    for pkg in pkg_dirs {
        push_unique_canonical_path(&mut expanded_pkg_dirs, pkg, 32);
    }

    for pkg in expanded_pkg_dirs {
        let rel_targets = [
            PathBuf::from("bundle").join("gemini.js"),
            PathBuf::from("dist").join("src").join("code_assist").join("oauth2.js"),
            PathBuf::from("node_modules")
                .join("@google")
                .join("gemini-cli-core")
                .join("dist")
                .join("src")
                .join("code_assist")
                .join("oauth2.js"),
            PathBuf::from("..")
                .join("gemini-cli-core")
                .join("dist")
                .join("src")
                .join("code_assist")
                .join("oauth2.js"),
            PathBuf::from("dist").join("index.js"),
        ];
        for rel in rel_targets {
            let target = pkg.join(rel);
            if target.is_file() {
                push_unique_canonical_path(&mut scan_files, target, 16);
            }
        }
    }

    scan_files
}

/// 扫描本机已安装的 `@google/gemini-cli` 文件提取成对 OAuth 凭据（按规范化自定义路径为键缓存，非空永久缓存、空结果 60s 负缓存）
fn scan_installed_gemini_cli_oauth_pairs(
    custom_exe_path: Option<&str>,
    custom_home: Option<&Path>,
) -> Vec<(String, String)> {
    let norm_exe: Option<String> = custom_exe_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let use_cache = custom_home.is_none();
    if use_cache {
        if let Ok(guard) = GEMINI_CLI_INSTALL_SCAN_CACHE.lock() {
            if let Some(ref cached) = *guard {
                if cached.custom_exe_key == norm_exe
                    && (!cached.pairs.is_empty()
                        || cached.scanned_at.elapsed() < Duration::from_secs(60))
                {
                    return cached.pairs.clone();
                }
            }
        }
    }

    let mut pairs: Vec<(String, String)> = Vec::new();
    for file_path in collect_gemini_cli_scan_files(norm_exe.as_deref(), custom_home) {
        let (mut ids, mut secs) = scan_file_for_google_oauth_tokens(&file_path);
        ids.truncate(6);
        secs.truncate(6);
        for cid in &ids {
            for csec in &secs {
                if !pairs.iter().any(|(id, sec)| id == cid && sec == csec) {
                    pairs.push((cid.clone(), csec.clone()));
                }
            }
        }
    }

    if use_cache {
        if let Ok(mut g) = GEMINI_CLI_INSTALL_SCAN_CACHE.lock() {
            *g = Some(CachedGeminiInstallScan {
                custom_exe_key: norm_exe,
                pairs: pairs.clone(),
                scanned_at: std::time::Instant::now(),
            });
        }
    }
    pairs
}

/// 扫描本机已安装的 `@google/gemini-cli` 或显式 `~/.gemini/oauth_client.json`，提取 Gemini CLI OAuth Client 候选（零硬编码密钥）
pub fn discover_local_gemini_cli_oauth_candidates(
    custom_exe_path: Option<&str>,
    custom_home: Option<&Path>,
) -> Option<DiscoveredOAuthCandidates> {
    let resolved_home = custom_home.map(Path::to_path_buf).or_else(dirs::home_dir);
    let mut client_ids: Vec<String> = Vec::new();
    let mut client_secrets: Vec<String> = Vec::new();
    let mut source_label = String::new();

    if let Some(ref home) = resolved_home {
        for (path, label) in [
            (
                home.join(".agent-proxy-hub")
                    .join("gemini_cli_oauth_client.json"),
                "本地 gemini_cli_oauth_client.json",
            ),
            (
                home.join(".gemini").join("oauth_client.json"),
                "本地 ~/.gemini/oauth_client.json",
            ),
        ] {
            if let Some((cid, csec)) = read_google_oauth_client_json(&path) {
                if !client_ids.contains(&cid) {
                    client_ids.push(cid);
                }
                if !client_secrets.contains(&csec) {
                    client_secrets.push(csec);
                }
                if source_label.is_empty() {
                    source_label = label.to_string();
                }
            }
        }
    }

    for (cid, csec) in scan_installed_gemini_cli_oauth_pairs(custom_exe_path, custom_home) {
        if !client_ids.contains(&cid) {
            client_ids.push(cid);
        }
        if !client_secrets.contains(&csec) {
            client_secrets.push(csec);
        }
        if source_label.is_empty() {
            source_label = "已自动适配本机 Gemini CLI 客户端".to_string();
        }
    }

    if client_ids.is_empty() || client_secrets.is_empty() {
        return None;
    }

    // 优先将 Gemini CLI 官方公开前缀客户端排至首位
    let mut official = Vec::new();
    let mut others = Vec::new();
    for id in client_ids {
        if id.starts_with(GEMINI_CLI_OFFICIAL_OAUTH_CLIENT_ID_PREFIX) {
            official.push(id);
        } else {
            others.push(id);
        }
    }
    official.extend(others);
    official.truncate(6);
    client_secrets.truncate(6);

    Some(DiscoveredOAuthCandidates {
        client_ids: official,
        client_secrets,
        source_label: if source_label.is_empty() {
            "已自动适配本机 Gemini CLI 客户端".to_string()
        } else {
            source_label
        },
    })
}

/// 解析 Gemini CLI 专属 OAuth Client 候选列表（环境变量 > 显式配置文件 > 本机已安装 Gemini CLI 扫描），不混入 Antigravity 缓存
pub fn resolve_gemini_cli_oauth_client_candidates(
    custom_exe_path: Option<&str>,
    custom_home: Option<&Path>,
    preferred_client_id: Option<&str>,
) -> Result<Vec<OAuthClientConfig>, OAuthError> {
    let mut pairs: Vec<OAuthClientConfig> = Vec::new();
    let push_pair = |list: &mut Vec<OAuthClientConfig>, cid: String, csec: String| {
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
    };

    // 1. 环境变量显式覆写（仅在未指定隔离 custom_home 时读取宿主环境变量）
    if custom_home.is_none() {
        let env_id = std::env::var("APH_GEMINI_CLI_OAUTH_CLIENT_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let env_sec = std::env::var("APH_GEMINI_CLI_OAUTH_CLIENT_SECRET")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let (Some(cid), Some(csec)) = (env_id, env_sec) {
            push_pair(&mut pairs, cid, csec);
        }
    }

    // 2. 显式本地 JSON 配置文件（即时读取，成对精确匹配，不产生交叉笛卡尔积）
    if let Some(home) = custom_home.map(Path::to_path_buf).or_else(dirs::home_dir) {
        for path in [
            home.join(".agent-proxy-hub")
                .join("gemini_cli_oauth_client.json"),
            home.join(".gemini").join("oauth_client.json"),
        ] {
            if let Some((cid, csec)) = read_google_oauth_client_json(&path) {
                push_pair(&mut pairs, cid, csec);
            }
        }
    }

    // 3. 本机已安装 Gemini CLI 扫描（复用进程级缓存，同文件精确成对）
    for (cid, csec) in scan_installed_gemini_cli_oauth_pairs(custom_exe_path, custom_home) {
        push_pair(&mut pairs, cid, csec);
    }

    if pairs.is_empty() {
        return Err(OAuthError::ConfigMissing(
            "未检测到 Gemini CLI OAuth 客户端凭据：请先安装 @google/gemini-cli（自动识别），或在 ~/.agent-proxy-hub/gemini_cli_oauth_client.json / ~/.gemini/oauth_client.json / 环境变量 APH_GEMINI_CLI_OAUTH_CLIENT_ID & APH_GEMINI_CLI_OAUTH_CLIENT_SECRET 中配置。".to_string(),
        ));
    }

    if preferred_client_id.is_some() {
        prioritize_oauth_candidates_by_client_id(&mut pairs, preferred_client_id);
    } else {
        let mut official = Vec::new();
        let mut rest = Vec::new();
        for cfg in pairs {
            if cfg
                .client_id
                .starts_with(GEMINI_CLI_OFFICIAL_OAUTH_CLIENT_ID_PREFIX)
            {
                official.push(cfg);
            } else {
                rest.push(cfg);
            }
        }
        official.extend(rest);
        pairs = official;
    }

    Ok(pairs)
}

fn scan_bytes_for_google_oauth_tokens(slice: &[u8], ids: &mut Vec<String>, secs: &mut Vec<String>) {
    static CID_RE: once_cell::sync::Lazy<regex::bytes::Regex> = once_cell::sync::Lazy::new(|| {
        regex::bytes::Regex::new(r"\d{10,14}-[a-z0-9]{20,40}\.apps\.googleusercontent\.com").unwrap()
    });
    // Google OAuth Client Secret 固定为 "GOCSPX-" + 28 位 Base64URL 字符（总长严格 35 字节）。
    // Go 二进制（language_server）字符串表无 '\0' 分隔，必须使用精确长度 {28}，
    // 否则贪婪匹配会吞并紧邻的下一个字符串（如 "https"、"cloudcode-pa"）导致 invalid_client。
    static CSEC_RE: once_cell::sync::Lazy<regex::bytes::Regex> = once_cell::sync::Lazy::new(|| {
        regex::bytes::Regex::new(r"GOCSPX-[A-Za-z0-9_-]{28}").unwrap()
    });

    for m in CID_RE.find_iter(slice) {
        if let Ok(s) = std::str::from_utf8(m.as_bytes()) {
            let s = s.to_string();
            if !ids.contains(&s) {
                ids.push(s);
            }
        }
    }
    for m in CSEC_RE.find_iter(slice) {
        if let Ok(s) = std::str::from_utf8(m.as_bytes()) {
            let s = s.to_string();
            if !secs.contains(&s) {
                secs.push(s);
            }
        }
    }
}

fn scan_file_for_google_oauth_tokens(path: &Path) -> (Vec<String>, Vec<String>) {
    use std::io::Read;

    let Ok(mut file) = fs::File::open(path) else {
        return (Vec::new(), Vec::new());
    };
    let mut ids = Vec::new();
    let mut secs = Vec::new();
    let chunk_size = 1024 * 1024; // 1 MB 流式扫描，峰值内存极低
    let overlap = 128;
    let mut buf = vec![0u8; chunk_size + overlap];
    let mut carry = 0usize;

    loop {
        let Ok(n) = file.read(&mut buf[carry..carry + chunk_size]) else {
            break;
        };
        if n == 0 {
            break;
        }
        let valid_len = carry + n;
        let slice = &buf[..valid_len];

        scan_bytes_for_google_oauth_tokens(slice, &mut ids, &mut secs);

        if valid_len > overlap {
            buf.copy_within(valid_len - overlap..valid_len, 0);
            carry = overlap;
        } else {
            carry = valid_len;
        }
    }
    (ids, secs)
}

/// 构造标准 Google OAuth 2.0 授权 URL（离线获取 Refresh Token + 32 字节 CSRF state）
pub fn build_google_oauth_authorize_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
) -> Result<String, String> {
    let mut url = Url::parse(GOOGLE_OAUTH_AUTH_URL).map_err(|e| e.to_string())?;
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", GOOGLE_OAUTH_SCOPES)
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("include_granted_scopes", "true")
        .append_pair("state", state);
    Ok(url.to_string())
}

/// 构造 Gemini CLI 专属 Google OAuth 2.0 授权 URL（使用标准 cloud-platform/userinfo scope，不带 Antigravity 专属 scope）
pub fn build_gemini_cli_oauth_authorize_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
) -> Result<String, String> {
    let mut url = Url::parse(GOOGLE_OAUTH_AUTH_URL).map_err(|e| e.to_string())?;
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", GEMINI_CLI_OAUTH_SCOPES)
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("include_granted_scopes", "true")
        .append_pair("state", state);
    Ok(url.to_string())
}

fn form_urlencode(pairs: &[(&str, &str)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

fn decode_chunked_body(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(crlf) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_hex = std::str::from_utf8(&raw[pos..pos + crlf])
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        pos += crlf + 2;
        if chunk_len == 0 || pos + chunk_len > raw.len() {
            break;
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len + 2;
    }
    out
}

fn build_strict_tls_config() -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut cfg = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    // 显式声明仅协商 http/1.1，避免服务端升级 h2 导致 HTTP/1.1 解析失败
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(cfg)
}

/// 经由目标绑定节点（物理网卡直绑 + L1/L2/双跳通用）发起 HTTPS JSON 请求；测试环境下支持 127.0.0.1 明文 Mock 端点
pub async fn http_json_over_node(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    method: &str,
    url_str: &str,
    extra_headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
) -> Result<(u16, String), OAuthError> {
    http_json_over_node_with_options(
        connector,
        relay_node,
        landing_node,
        settings,
        method,
        url_str,
        extra_headers,
        body,
        15,
        false,
    )
    .await
}

#[allow(dead_code)]
async fn http_json_over_node_with_timeout(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    method: &str,
    url_str: &str,
    extra_headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
    timeout_secs: u64,
) -> Result<(u16, String), OAuthError> {
    http_json_over_node_with_options(
        connector,
        relay_node,
        landing_node,
        settings,
        method,
        url_str,
        extra_headers,
        body,
        timeout_secs,
        false,
    )
    .await
}

fn contains_crlf_or_nul(s: &str) -> bool {
    s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

fn is_valid_http_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^'
                        | b'_' | b'`' | b'|' | b'~'
                )
        })
}

#[allow(clippy::too_many_arguments)]
async fn http_json_over_node_with_options(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    method: &str,
    url_str: &str,
    extra_headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
    timeout_secs: u64,
    allow_loopback_http: bool,
) -> Result<(u16, String), OAuthError> {
    let parsed = Url::parse(url_str).map_err(|e| OAuthError::Protocol(format!("无效 URL: {e}")))?;
    let scheme = parsed.scheme();
    let host = parsed
        .host_str()
        .ok_or_else(|| OAuthError::Protocol("URL 缺少主机名".to_string()))?
        .to_string();
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| OAuthError::Protocol("URL 缺少端口".to_string()))?;
    let mut path_and_query = parsed.path().to_string();
    if let Some(q) = parsed.query() {
        path_and_query.push('?');
        path_and_query.push_str(q);
    }

    if contains_crlf_or_nul(method)
        || method.is_empty()
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || contains_crlf_or_nul(&path_and_query)
        || contains_crlf_or_nul(&host)
    {
        return Err(OAuthError::Protocol(
            "安全拦截：HTTP 请求行或主机名包含非法控制字符".to_string(),
        ));
    }

    let is_loopback_mock = allow_loopback_http
        && scheme == "http"
        && (host == "127.0.0.1" || host == "localhost" || host == "::1");
    if scheme != "https" && !is_loopback_mock {
        return Err(OAuthError::Protocol(
            "安全拦截：上游请求仅允许 HTTPS 经代理出站".to_string(),
        ));
    }

    let mut req_buf = String::with_capacity(512);
    let host_header = if (scheme == "https" && port == 443) || (scheme == "http" && port == 80) {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    let has_custom_ua = extra_headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("user-agent"));
    req_buf.push_str(&format!("{method} {path_and_query} HTTP/1.1\r\n"));
    req_buf.push_str(&format!("Host: {host_header}\r\n"));
    if !has_custom_ua {
        req_buf.push_str("User-Agent: AgentProxyHub-OAuth/2.2\r\n");
    }
    req_buf.push_str("Accept: application/json\r\n");
    req_buf.push_str("Accept-Encoding: identity\r\n");
    req_buf.push_str("Connection: close\r\n");
    for (k, v) in extra_headers {
        if !is_valid_http_header_name(k) || contains_crlf_or_nul(v) {
            return Err(OAuthError::Protocol(
                "安全拦截：HTTP 请求头包含非法名称或换行控制字符".to_string(),
            ));
        }
        req_buf.push_str(&format!("{k}: {v}\r\n"));
    }
    let body_bytes = if let Some((ct, payload)) = body {
        if contains_crlf_or_nul(ct) {
            return Err(OAuthError::Protocol(
                "安全拦截：Content-Type 包含非法控制字符".to_string(),
            ));
        }
        req_buf.push_str(&format!("Content-Type: {ct}\r\n"));
        req_buf.push_str(&format!("Content-Length: {}\r\n", payload.len()));
        payload.as_bytes()
    } else {
        &[][..]
    };
    req_buf.push_str("\r\n");

    tokio::time::timeout(Duration::from_secs(timeout_secs.max(3)), async {
        let resp_bytes = if is_loopback_mock {
            let mut tcp = TcpStream::connect((host.as_str(), port))
                .await
                .map_err(|e| OAuthError::Network(format!("连接本地 Mock OAuth 失败: {e}")))?;
            tcp.write_all(req_buf.as_bytes())
                .await
                .map_err(|e| OAuthError::Network(e.to_string()))?;
            if !body_bytes.is_empty() {
                tcp.write_all(body_bytes)
                    .await
                    .map_err(|e| OAuthError::Network(e.to_string()))?;
            }
            tcp.flush()
                .await
                .map_err(|e| OAuthError::Network(e.to_string()))?;
            read_http_response_bounded(&mut tcp).await?
        } else {
            let mut last_err: Option<OAuthError> = None;
            let mut got_bytes: Option<Vec<u8>> = None;
            const RETRY_DELAYS_MS: [u64; 2] = [250, 600];
            for attempt in 0..3 {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(RETRY_DELAYS_MS[attempt - 1])).await;
                }
                let attempt_res: Result<Vec<u8>, OAuthError> = async {
                    let stream = connector
                        .connect_chain(relay_node, landing_node, &host, port, settings)
                        .await
                        .map_err(|e| {
                            OAuthError::Network(format!(
                                "经由节点「{}」拨通 {host}:{port} 失败: {e}",
                                landing_node.name
                            ))
                        })?;
                    let server_name = ServerName::try_from(host.clone())
                        .map_err(|e| OAuthError::Protocol(format!("无效 TLS 主机名 {host}: {e}")))?;
                    let tls_connector = TlsConnector::from(build_strict_tls_config());
                    let mut tls = tls_connector
                        .connect(server_name, stream)
                        .await
                        .map_err(|e| OAuthError::Network(format!("与 {host} 建立 TLS 失败: {e}")))?;
                    tls.write_all(req_buf.as_bytes())
                        .await
                        .map_err(|e| OAuthError::Network(e.to_string()))?;
                    if !body_bytes.is_empty() {
                        tls.write_all(body_bytes)
                            .await
                            .map_err(|e| OAuthError::Network(e.to_string()))?;
                    }
                    tls.flush()
                        .await
                        .map_err(|e| OAuthError::Network(e.to_string()))?;
                    read_http_response_bounded(&mut tls).await
                }
                .await;

                match attempt_res {
                    Ok(bytes) => {
                        got_bytes = Some(bytes);
                        break;
                    }
                    Err(e) => {
                        let msg_low = e.to_string().to_ascii_lowercase();
                        let transient_net = matches!(e, OAuthError::Network(_))
                            && (msg_low.contains("cannot decrypt")
                                || msg_low.contains("unexpected eof")
                                || msg_low.contains("connection reset")
                                || msg_low.contains("broken pipe")
                                || msg_low.contains("close_notify")
                                || msg_low.contains("timed out")
                                || msg_low.contains("超时"));
                        last_err = Some(e);
                        if !transient_net || attempt >= 2 {
                            break;
                        }
                    }
                }
            }
            match got_bytes {
                Some(b) => b,
                None => return Err(last_err.unwrap_or_else(|| OAuthError::Network("OAuth 请求失败".to_string()))),
            }
        };

        let Some(sep) = resp_bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
            return Err(OAuthError::Protocol("收到不完整的 HTTP 响应头".to_string()));
        };
        let header_str = std::str::from_utf8(&resp_bytes[..sep]).unwrap_or("");
        let status_code = header_str
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .ok_or_else(|| OAuthError::Protocol("无法解析 HTTP 状态码".to_string()))?;
        let raw_body = &resp_bytes[sep + 4..];
        let body_vec = if header_str
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            decode_chunked_body(raw_body)
        } else {
            raw_body.to_vec()
        };
        let body_text = String::from_utf8_lossy(&body_vec).into_owned();
        Ok((status_code, body_text))
    })
    .await
    .map_err(|_| {
        OAuthError::Network(format!(
            "经独立节点请求上游超时 ({}s)",
            timeout_secs.max(3)
        ))
    })?
}

/// 面向自定义 API Key / 中转站端点的轻量 HTTP(S) 探针：
/// - 目标为本机回环或局域网私有地址时直接本机建连（避免把内网中转误发往海外节点）
/// - 公网地址严格经由 `connector.connect_chain(relay, landing, ...)` 出站，绝不泄露宿主机 IP
#[allow(clippy::too_many_arguments)]
pub(crate) async fn http_probe_custom_relay_endpoint(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    url_str: &str,
    extra_headers: &[(&str, &str)],
    timeout_secs: u64,
    is_local_private: bool,
) -> Result<(u16, String), OAuthError> {
    let parsed = Url::parse(url_str).map_err(|e| OAuthError::Protocol(format!("无效 URL: {e}")))?;
    let scheme = parsed.scheme();
    if scheme != "https" && scheme != "http" {
        return Err(OAuthError::Protocol("仅支持 http:// 或 https:// 协议".to_string()));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| OAuthError::Protocol("URL 缺少主机名".to_string()))?
        .to_string();
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| OAuthError::Protocol("URL 缺少端口".to_string()))?;
    let mut path_and_query = parsed.path().to_string();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(q) = parsed.query() {
        path_and_query.push('?');
        path_and_query.push_str(q);
    }
    if contains_crlf_or_nul(&path_and_query) || contains_crlf_or_nul(&host) {
        return Err(OAuthError::Protocol(
            "安全拦截：请求路径或主机名包含非法控制字符".to_string(),
        ));
    }

    let host_header = if (scheme == "https" && port == 443) || (scheme == "http" && port == 80) {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    let mut req_buf = String::with_capacity(512);
    req_buf.push_str(&format!("GET {path_and_query} HTTP/1.1\r\n"));
    req_buf.push_str(&format!("Host: {host_header}\r\n"));
    req_buf.push_str("User-Agent: AgentProxyHub-RelayProbe/2.8\r\n");
    req_buf.push_str("Accept: application/json\r\n");
    req_buf.push_str("Accept-Encoding: identity\r\n");
    req_buf.push_str("Connection: close\r\n");
    for (k, v) in extra_headers {
        if !is_valid_http_header_name(k) || contains_crlf_or_nul(v) {
            return Err(OAuthError::Protocol(
                "安全拦截：请求头包含非法名称或控制字符".to_string(),
            ));
        }
        req_buf.push_str(&format!("{k}: {v}\r\n"));
    }
    req_buf.push_str("\r\n");

    tokio::time::timeout(Duration::from_secs(timeout_secs.max(4)), async {
        let mut raw_stream: aph_net::BoxedStream = if is_local_private {
            let clean = host.trim_matches(|c| c == '[' || c == ']');
            let tcp = TcpStream::connect((clean, port))
                .await
                .map_err(|e| OAuthError::Network(format!("连接本地/内网中转端点 {host}:{port} 失败: {e}")))?;
            Box::new(tcp)
        } else {
            connector
                .connect_chain(relay_node, landing_node, &host, port, settings)
                .await
                .map_err(|e| {
                    OAuthError::Network(format!(
                        "经由节点「{}」拨通中转端点 {host}:{port} 失败: {e}",
                        landing_node.name
                    ))
                })?
        };

        let resp_bytes = if scheme == "https" {
            let clean = host.trim_matches(|c| c == '[' || c == ']').to_string();
            let server_name = ServerName::try_from(clean)
                .map_err(|e| OAuthError::Protocol(format!("无效 TLS 主机名 {host}: {e}")))?;
            let tls_connector = TlsConnector::from(build_strict_tls_config());
            let mut tls = tls_connector
                .connect(server_name, raw_stream)
                .await
                .map_err(|e| OAuthError::Network(format!("与中转端点 {host} 建立 TLS 失败: {e}")))?;
            tls.write_all(req_buf.as_bytes())
                .await
                .map_err(|e| OAuthError::Network(e.to_string()))?;
            tls.flush()
                .await
                .map_err(|e| OAuthError::Network(e.to_string()))?;
            read_http_response_bounded(&mut tls).await?
        } else {
            raw_stream
                .write_all(req_buf.as_bytes())
                .await
                .map_err(|e| OAuthError::Network(e.to_string()))?;
            raw_stream
                .flush()
                .await
                .map_err(|e| OAuthError::Network(e.to_string()))?;
            read_http_response_bounded(&mut raw_stream).await?
        };

        let Some(sep) = resp_bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
            return Err(OAuthError::Protocol("中转端点返回了不完整的 HTTP 响应头".to_string()));
        };
        let header_str = std::str::from_utf8(&resp_bytes[..sep]).unwrap_or("");
        let status_code = header_str
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .ok_or_else(|| OAuthError::Protocol("无法解析中转端点 HTTP 状态码".to_string()))?;
        let raw_body = &resp_bytes[sep + 4..];
        let body_vec = if header_str
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            decode_chunked_body(raw_body)
        } else {
            raw_body.to_vec()
        };
        let body_text = String::from_utf8_lossy(&body_vec).into_owned();
        Ok((status_code, body_text))
    })
    .await
    .map_err(|_| OAuthError::Network("探测自定义中转端点超时".to_string()))?
}

fn is_chunked_body_complete(raw: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(crlf) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            return false;
        };
        let size_hex = std::str::from_utf8(&raw[pos..pos + crlf])
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            return false;
        };
        pos += crlf + 2;
        if size == 0 {
            // 零长度终止块后至少还有 "\r\n"（或可选 trailer + "\r\n\r\n"）
            return raw[pos..].starts_with(b"\r\n")
                || raw[pos..].windows(4).any(|w| w == b"\r\n\r\n");
        }
        if pos + size + 2 > raw.len() {
            return false;
        }
        pos += size + 2;
    }
    false
}

async fn read_http_response_bounded<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<Vec<u8>, OAuthError> {
    let mut out = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;

    loop {
        match stream.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                let remain = MAX_OAUTH_HTTP_BODY.saturating_sub(out.len());
                if remain == 0 {
                    break;
                }
                out.extend_from_slice(&chunk[..n.min(remain)]);

                if header_end.is_none() {
                    if let Some(sep) = out.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(sep);
                        let hdr = std::str::from_utf8(&out[..sep]).unwrap_or("");
                        for line in hdr.lines().skip(1) {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    content_length = v.trim().parse::<usize>().ok();
                                } else if k.trim().eq_ignore_ascii_case("transfer-encoding")
                                    && v.to_ascii_lowercase().contains("chunked")
                                {
                                    is_chunked = true;
                                }
                            }
                        }
                    }
                }

                if let Some(sep) = header_end {
                    let body = &out[sep + 4..];
                    if let Some(cl) = content_length {
                        if body.len() >= cl {
                            break;
                        }
                    } else if is_chunked && is_chunked_body_complete(body) {
                        break;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && header_end.is_some() => {
                // Google GFE 及住宅/中转代理在 HTTP/1.1 Connection: close 响应发完后常直接发 TCP FIN，
                // 不发 TLS close_notify；rustls 会报 UnexpectedEof，但完整 HTTP 响应已在缓冲区内。
                break;
            }
            Err(e) => {
                return Err(OAuthError::Network(format!("读取 OAuth 响应失败: {e}")));
            }
        }
    }
    Ok(out)
}

fn parse_oauth_token_response(status: u16, body: &str) -> Result<OAuthTokenResponse, OAuthError> {
    let val: Value = serde_json::from_str(body)
        .map_err(|_| OAuthError::Protocol(format!("OAuth 返回非 JSON 响应 (HTTP {status})")))?;

    if status < 200 || status >= 300 {
        let err_code = val.get("error").and_then(Value::as_str).unwrap_or("oauth_error");
        let err_desc = val
            .get("error_description")
            .and_then(Value::as_str)
            .unwrap_or("Google OAuth 拒绝了该请求");
        if err_code.eq_ignore_ascii_case("invalid_grant") {
            return Err(OAuthError::Revoked(format!(
                "Refresh Token 已失效 (invalid_grant: {err_desc})"
            )));
        }
        if err_code.eq_ignore_ascii_case("invalid_client")
            || err_code.eq_ignore_ascii_case("unauthorized_client")
        {
            return Err(OAuthError::InvalidClient(format!(
                "OAuth Client 不匹配 ({err_code}: {err_desc})"
            )));
        }
        return Err(OAuthError::Protocol(format!(
            "Google OAuth 返回 HTTP {status} ({err_code}): {err_desc}"
        )));
    }

    let access_token = val
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("OAuth 响应缺少 access_token".to_string()))?
        .to_string();
    let refresh_token = val
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let id_token = val
        .get("id_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let expires_in = val.get("expires_in").and_then(Value::as_i64).unwrap_or(3599);
    let token_type = val
        .get("token_type")
        .and_then(Value::as_str)
        .unwrap_or("Bearer")
        .to_string();

    Ok(OAuthTokenResponse {
        access_token,
        refresh_token,
        id_token,
        expires_in,
        token_type,
    })
}

/// 经独立出口节点使用 Refresh Token 刷新 Access Token
pub async fn refresh_google_access_token(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    cfg: &OAuthClientConfig,
    refresh_token: &str,
) -> Result<OAuthTokenResponse, OAuthError> {
    let endpoint = cfg
        .token_endpoint_override
        .as_deref()
        .unwrap_or(GOOGLE_OAUTH_TOKEN_URL);
    let form = form_urlencode(&[
        ("client_id", &cfg.client_id),
        ("client_secret", &cfg.client_secret),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
    ]);
    let allow_loopback = cfg.token_endpoint_override.is_some();
    let (status, body) = http_json_over_node_with_options(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        endpoint,
        &[("User-Agent", NATIVE_OAUTH_USER_AGENT)],
        Some(("application/x-www-form-urlencoded", &form)),
        15,
        allow_loopback,
    )
    .await?;
    parse_oauth_token_response(status, &body)
}

/// 经独立出口节点使用 Authorization Code 换取 Refresh Token 与 Access Token
pub async fn exchange_google_auth_code(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    cfg: &OAuthClientConfig,
    code: &str,
    redirect_uri: &str,
) -> Result<OAuthTokenResponse, OAuthError> {
    let endpoint = cfg
        .token_endpoint_override
        .as_deref()
        .unwrap_or(GOOGLE_OAUTH_TOKEN_URL);
    let form = form_urlencode(&[
        ("client_id", &cfg.client_id),
        ("client_secret", &cfg.client_secret),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("grant_type", "authorization_code"),
    ]);
    let allow_loopback = cfg.token_endpoint_override.is_some();
    let (status, body) = http_json_over_node_with_options(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        endpoint,
        &[("User-Agent", NATIVE_OAUTH_USER_AGENT)],
        Some(("application/x-www-form-urlencoded", &form)),
        15,
        allow_loopback,
    )
    .await?;
    parse_oauth_token_response(status, &body)
}

/// 经独立出口节点拉取 Google 账号真实邮箱与显示名
pub async fn fetch_google_userinfo(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    cfg: &OAuthClientConfig,
    access_token: &str,
) -> Result<GoogleUserInfo, OAuthError> {
    let endpoint = cfg
        .userinfo_endpoint_override
        .as_deref()
        .unwrap_or(GOOGLE_OAUTH_USERINFO_URL);
    let auth_header = format!("Bearer {access_token}");
    let allow_loopback = cfg.userinfo_endpoint_override.is_some();
    let (status, body) = http_json_over_node_with_options(
        connector,
        relay_node,
        landing_node,
        settings,
        "GET",
        endpoint,
        &[("Authorization", &auth_header)],
        None,
        15,
        allow_loopback,
    )
    .await?;

    if status < 200 || status >= 300 {
        return Err(OAuthError::Protocol(format!(
            "获取 Google 用户信息失败 (HTTP {status})"
        )));
    }
    let val: Value = serde_json::from_str(&body)
        .map_err(|_| OAuthError::Protocol("Google userinfo 返回非 JSON 数据".to_string()))?;
    let email = val
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("Google userinfo 响应缺少 email 字段".to_string()))?
        .to_string();
    let display_name = val
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(GoogleUserInfo {
        email,
        display_name,
    })
}

// ==================== 5. Google Cloud Code / Antigravity 实时订阅等级与官方分组配额查询 ====================

/// Antigravity 官方客户端唯一权威 Cloud Code 端点（与桌面端 LS_CLOUD_CODE_ENDPOINT 对齐）。
/// 严禁回退至 cloudcode-pa.googleapis.com（其为独立未消费配额池，会返回全 100% 满额假数据覆盖真实已耗配额）。
pub const CLOUDCODE_ENDPOINTS: &[&str] = &[
    "https://daily-cloudcode-pa.googleapis.com",
];

const AGY_CLOUDCODE_IDE_VERSION: &str = "2.25.0";
const AGY_CLOUDCODE_CL: &str = "1003475615";

fn cloudcode_os_arch() -> (&'static str, &'static str, &'static str) {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        _ => "windows",
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "amd64",
    };
    let platform = match (os, arch) {
        ("darwin", "arm64") => "DARWIN_ARM64",
        ("darwin", "amd64") => "DARWIN_AMD64",
        ("linux", "arm64") => "LINUX_ARM64",
        ("linux", "amd64") => "LINUX_AMD64",
        _ => "WINDOWS_AMD64",
    };
    (os, arch, platform)
}

fn is_retired_argon_bucket(id: &str) -> bool {
    let low = id.trim().to_ascii_lowercase();
    matches!(
        low.as_str(),
        "argon" | "argon:weekly" | "argon:5h" | "gemini-argon" | "gemini-argon-wtu"
    ) || (low.starts_with("gemini-argon-") && (low.ends_with("-weekly") || low.ends_with("-5h")))
}

/// 判断桶 key 是否属于 Antigravity 官方规范四槽位（Gemini 5h/7d + Claude 5h/7d）
pub fn is_canonical_agy_quota_bucket_key(key: &str) -> bool {
    matches!(key, "gemini:5h" | "gemini:weekly" | "claude:5h" | "claude:weekly")
}

/// 判断持久化配额快照是否已升级为新版官方 `cloudcode_summary` 规范四槽位结构
pub fn is_canonical_agy_quota_snapshot(quota: &AccountQuotaSnapshot) -> bool {
    quota.source == "cloudcode_summary"
        && !quota.buckets.is_empty()
        && quota
            .buckets
            .iter()
            .all(|b| is_canonical_agy_quota_bucket_key(&b.key))
}

fn canonical_bucket_rank(key: &str) -> u8 {
    match key {
        "gemini:5h" => 0,
        "gemini:weekly" => 1,
        "claude:5h" => 2,
        "claude:weekly" => 3,
        _ => 4,
    }
}

fn apply_weekly_exhaustion_blocking(buckets: &mut [AccountQuotaBucket]) {
    let gemini_weekly_zero = buckets
        .iter()
        .any(|b| b.key == "gemini:weekly" && b.remaining_percent <= 0);
    let claude_weekly_zero = buckets
        .iter()
        .any(|b| b.key == "claude:weekly" && b.remaining_percent <= 0);

    for b in buckets.iter_mut() {
        if (b.key == "gemini:5h" && gemini_weekly_zero)
            || (b.key == "claude:5h" && claude_weekly_zero)
        {
            b.blocked_by_weekly = true;
            b.tone = "critical".to_string();
        }
    }
}

fn normalize_google_plan_tier(raw_id: Option<&str>, raw_name: Option<&str>) -> Option<(String, String)> {
    let combined = format!(
        "{} {}",
        raw_id.unwrap_or(""),
        raw_name.unwrap_or("")
    )
    .to_ascii_lowercase();
    if combined.trim().is_empty() {
        return None;
    }
    if combined.contains("ultra") {
        return Some(("ULTRA".to_string(), "Google AI Ultra".to_string()));
    }
    if combined.contains("pro") {
        return Some(("PRO".to_string(), "Google AI Pro".to_string()));
    }
    if combined.contains("enterprise") {
        return Some(("ENTERPRISE".to_string(), "Google Enterprise".to_string()));
    }
    if combined.contains("standard") || combined.contains("free") || combined.contains("legacy") {
        return Some(("FREE".to_string(), "Google Free Tier".to_string()));
    }
    let clean = raw_id
        .or(raw_name)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some((clean.to_uppercase(), clean.to_string()))
}

/// 解析 loadCodeAssist 响应，提取 (plan_tier, plan_label, project_id)
pub fn parse_cloudcode_load_assist(body: &str) -> (Option<String>, Option<String>, Option<String>) {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return (None, None, None);
    };
    let paid = val.get("paidTier").and_then(Value::as_object);
    let current = val.get("currentTier").and_then(Value::as_object);

    let tier = paid
        .and_then(|o| {
            normalize_google_plan_tier(
                o.get("id").and_then(Value::as_str),
                o.get("name").and_then(Value::as_str),
            )
        })
        .or_else(|| {
            current.and_then(|o| {
                normalize_google_plan_tier(
                    o.get("id").and_then(Value::as_str),
                    o.get("name").and_then(Value::as_str),
                )
            })
        });

    let project_id = match val.get("cloudaicompanionProject") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Object(o)) => o
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => None,
    };

    match tier {
        Some((t, l)) => (Some(t), Some(l), project_id),
        None => (None, None, project_id),
    }
}

/// 兼容提取 Cloud Code `loadCodeAssist` 响应中可能出现的会员/订阅到期日期（如未来官方扩展字段）
fn extract_cloudcode_subscription_expiry(body: &str) -> Option<String> {
    let val = serde_json::from_str::<Value>(body).ok()?;
    let pick_date_from_obj = |obj: &serde_json::Map<String, Value>| -> Option<String> {
        for key in [
            "expirationTime",
            "expiresAt",
            "validUntil",
            "subscriptionEndTime",
            "subscriptionExpiresAt",
            "endTime",
        ] {
            if let Some(v) = obj.get(key) {
                if let Some(s) = v.as_str() {
                    if let Ok(d) = aph_core::normalize_membership_expires_at(s) {
                        return Some(d);
                    }
                } else if let Some(n) = v.as_i64() {
                    let ts = if n > 10_000_000_000 { n / 1000 } else { n };
                    if let Some(d) = aph_core::format_unix_ts_as_date(ts) {
                        return Some(d);
                    }
                }
            }
        }
        None
    };
    val.get("paidTier")
        .and_then(Value::as_object)
        .and_then(pick_date_from_obj)
        .or_else(|| {
            val.get("currentTier")
                .and_then(Value::as_object)
                .and_then(pick_date_from_obj)
        })
        .or_else(|| val.as_object().and_then(pick_date_from_obj))
}

fn format_reset_countdown(reset_iso: &str, now_ts: i64) -> Option<String> {
    let dt = DateTime::parse_from_rfc3339(reset_iso).ok()?;
    let diff = dt.timestamp() - now_ts;
    if diff <= 60 {
        return Some("即将重置".to_string());
    }
    let hours = diff / 3600;
    let mins = (diff % 3600) / 60;
    if hours >= 24 {
        let days = hours / 24;
        Some(format!("{days}d{}h 重置", hours % 24))
    } else if hours > 0 {
        Some(format!("{hours}h{mins:02}m 重置"))
    } else {
        Some(format!("{mins}m 重置"))
    }
}

/// 判断是否为 Google Cloud Code 满额（100%）未启动消耗时的惰性窗口占位 `resetTime`：
/// 当配额为 100% 时，Google 会动态返回 `now + 5h00m`（或 `now + 7d`），并不代表倒计时已在推进；
/// 识别后统一收敛为 `reset_at = None, reset_hint = "满额待用"`，避免界面一直停在 `5h00m 重置` 误导用户。
fn is_full_lazy_window_placeholder(
    pct: i32,
    period: Option<&str>,
    reset_iso: Option<&str>,
    now_ts: i64,
) -> bool {
    if pct < 100 {
        return false;
    }
    let Some(iso) = reset_iso else {
        return true;
    };
    let Ok(dt) = DateTime::parse_from_rfc3339(iso) else {
        return false;
    };
    let diff = dt.timestamp() - now_ts;
    match period {
        Some("5h") => (17_700..=18_300).contains(&diff), // 4h55m ~ 5h05m
        Some("weekly") => (601_200..=608_400).contains(&diff), // 6d23h ~ 7d01h
        _ => false,
    }
}

fn tone_for_remaining_percent(pct: i32) -> String {
    if pct <= 15 {
        "critical".to_string()
    } else if pct <= 35 {
        "warn".to_string()
    } else if pct >= 70 {
        "ok".to_string()
    } else {
        "indigo".to_string()
    }
}

fn infer_quota_window_tag(raw_hint: &str, reset_iso: Option<&str>, now_ts: i64) -> Option<&'static str> {
    let lower = raw_hint.to_ascii_lowercase();
    if lower.contains("7d")
        || lower.contains("7 day")
        || lower.contains("7-day")
        || lower.contains("week")
        || lower.contains("168h")
    {
        return Some("7d");
    }
    if lower.contains("5h")
        || lower.contains("5 hour")
        || lower.contains("5-hour")
        || lower.contains("5hr")
    {
        return Some("5h");
    }
    if lower.contains("24h") || lower.contains("daily") || lower.contains("1 day") {
        return Some("24h");
    }
    if let Some(iso) = reset_iso {
        if let Ok(dt) = DateTime::parse_from_rfc3339(iso) {
            let diff = dt.timestamp() - now_ts;
            if diff > 30 * 3600 {
                return Some("7d");
            }
            if diff > 0 && diff <= 12 * 3600 {
                return Some("5h");
            }
        }
    }
    None
}

/// 解析 retrieveUserQuotaSummary 响应（对标 cockpit-tools antigravity_quota_summary.rs）：
/// - 识别官方 bucketId（gemini:5h / gemini:weekly / 3p:5h / 3p:weekly）并将 3p 映射为 Claude
/// - 过滤已退役的 argon 历史桶
/// - 周配额耗尽（0%）时自动标记对应 5h 窗口 blocked_by_weekly = true
pub fn parse_cloudcode_quota_summary(body: &str, now_ts: i64) -> Vec<AccountQuotaBucket> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };

    let mut raw_entries: Vec<(String, &serde_json::Map<String, Value>)> = Vec::new();
    if let Some(groups) = val.get("groups").and_then(Value::as_array) {
        for g in groups {
            let g_name = g
                .get("displayName")
                .or_else(|| g.get("display_name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if let Some(bs) = g.get("buckets").and_then(Value::as_array) {
                for b in bs {
                    if let Some(obj) = b.as_object() {
                        raw_entries.push((g_name.clone(), obj));
                    }
                }
            }
        }
    }
    if let Some(bs) = val.get("buckets").and_then(Value::as_array) {
        for b in bs {
            if let Some(obj) = b.as_object() {
                raw_entries.push((String::new(), obj));
            }
        }
    }

    let mut merged: std::collections::HashMap<String, AccountQuotaBucket> =
        std::collections::HashMap::new();

    for (g_name, obj) in raw_entries {
        let bucket_id = obj
            .get("bucketId")
            .or_else(|| obj.get("bucket_id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if is_retired_argon_bucket(bucket_id) || is_retired_argon_bucket(&g_name) {
            continue;
        }
        let is_disabled = obj.get("disabled").and_then(Value::as_bool) == Some(true);
        let reset_at = obj
            .get("resetTime")
            .or_else(|| obj.get("reset_time"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let window_raw = obj.get("window").and_then(Value::as_str).unwrap_or("");
        let explicit_frac = obj
            .get("remainingFraction")
            .or_else(|| obj.get("remaining_fraction"))
            .and_then(Value::as_f64);
        let has_positive_amount = obj
            .get("remainingAmount")
            .or_else(|| obj.get("remaining_amount"))
            .and_then(Value::as_f64)
            .is_some_and(|v| v > 0.0);

        if is_disabled && explicit_frac.is_none() {
            continue;
        }
        // Proto3 JSON 序列化会省略默认值为 0.0 的标量浮点字段；当槽位彻底耗尽归零（0%）时，
        // 上游仅保留 bucketId / window / resetTime 而省略 remainingFraction，需按 0.0 保留以触发 0% 与周限额联动阻断。
        let frac = match explicit_frac {
            Some(f) => f,
            None if !has_positive_amount
                && (reset_at.is_some()
                    || (!bucket_id.is_empty() && !window_raw.trim().is_empty())) =>
            {
                0.0
            }
            None => continue,
        };
        let pct = (frac.clamp(0.0, 1.0) * 100.0).round() as i32;
        let reset_hint = reset_at
            .as_deref()
            .and_then(|iso| format_reset_countdown(iso, now_ts));

        let display_name = obj
            .get("displayName")
            .or_else(|| obj.get("display_name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let desc = obj.get("description").and_then(Value::as_str).unwrap_or("");

        // 解析周期（5h / weekly）
        let id_low = bucket_id.to_ascii_lowercase();
        let period_str: Option<&'static str> = if window_raw.eq_ignore_ascii_case("weekly")
            || window_raw.eq_ignore_ascii_case("7d")
            || id_low.ends_with("weekly")
            || id_low.ends_with("7d")
        {
            Some("weekly")
        } else if window_raw.eq_ignore_ascii_case("5h") || id_low.ends_with("5h") {
            Some("5h")
        } else {
            let combined_hint = format!("{window_raw} {display_name} {bucket_id} {desc}");
            match infer_quota_window_tag(&combined_hint, reset_at.as_deref(), now_ts) {
                Some("7d") => Some("weekly"),
                Some("5h") => Some("5h"),
                _ => None,
            }
        };

        // 剥离周期后缀解析官方 group_key（关键："3p" => "claude"）
        let raw_prefix = if !id_low.is_empty() {
            let stripped = id_low
                .strip_suffix("weekly")
                .or_else(|| id_low.strip_suffix("5h"))
                .or_else(|| id_low.strip_suffix("7d"))
                .unwrap_or(id_low.as_str())
                .trim_end_matches([':', '-', '_']);
            if stripped.is_empty() {
                id_low.as_str()
            } else {
                stripped
            }
        } else {
            ""
        };
        if is_retired_argon_bucket(raw_prefix) {
            continue;
        }

        let combined_low = format!("{g_name} {display_name} {desc}").to_ascii_lowercase();
        let family = if raw_prefix == "3p"
            || raw_prefix.contains("claude")
            || combined_low.contains("claude")
            || combined_low.contains("anthropic")
        {
            "claude"
        } else if raw_prefix.starts_with("gemini") || combined_low.contains("gemini") {
            "gemini"
        } else {
            ""
        };

        // 严格收口为规范四槽位（Gemini · 5h / 7d 与 Claude · 5h / 7d），丢弃未知实验桶与杂项（避免混出 "5h 额度" / "Gemini Flash" 等）
        let (key, label, norm_period) = match (family, period_str) {
            ("gemini", Some("5h")) => ("gemini:5h", "Gemini · 5h", "5h"),
            ("gemini", Some("weekly")) => ("gemini:weekly", "Gemini · 7d", "weekly"),
            ("claude", Some("5h")) => ("claude:5h", "Claude · 5h", "5h"),
            ("claude", Some("weekly")) => ("claude:weekly", "Claude · 7d", "weekly"),
            ("gemini", None) => ("gemini:5h", "Gemini · 5h", "5h"),
            ("claude", None) => ("claude:5h", "Claude · 5h", "5h"),
            _ => continue,
        };

        let (final_reset_at, final_reset_hint) =
            if is_full_lazy_window_placeholder(pct, Some(norm_period), reset_at.as_deref(), now_ts)
            {
                (None, Some("满额待用".to_string()))
            } else {
                (reset_at, reset_hint)
            };

        let cand = AccountQuotaBucket {
            key: key.to_string(),
            label: label.to_string(),
            period: Some(norm_period.to_string()),
            remaining_percent: pct,
            reset_at: final_reset_at,
            reset_hint: final_reset_hint,
            blocked_by_weekly: false,
            tone: tone_for_remaining_percent(pct),
        };
        merged
            .entry(key.to_string())
            .and_modify(|existing| {
                if cand.remaining_percent < existing.remaining_percent {
                    *existing = cand.clone();
                }
            })
            .or_insert(cand);
    }

    let mut list: Vec<AccountQuotaBucket> = merged.into_values().collect();
    list.sort_by(|a, b| {
        canonical_bucket_rank(&a.key)
            .cmp(&canonical_bucket_rank(&b.key))
            .then_with(|| a.key.cmp(&b.key))
    });
    apply_weekly_exhaustion_blocking(&mut list);
    list.truncate(4);
    list
}

/// 解析 fetchAvailableModels 响应（仅在 retrieveUserQuotaSummary 不可用时作兜底）
pub fn parse_cloudcode_available_models(body: &str, now_ts: i64) -> Vec<AccountQuotaBucket> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(models_obj) = val.get("models").and_then(Value::as_object) else {
        return Vec::new();
    };

    let mut merged: std::collections::HashMap<String, AccountQuotaBucket> =
        std::collections::HashMap::new();

    for (model_id, meta) in models_obj {
        let Some(qi) = meta.get("quotaInfo").and_then(Value::as_object) else {
            continue;
        };
        let reset_at = qi
            .get("resetTime")
            .or_else(|| qi.get("reset_time"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let frac = match qi
            .get("remainingFraction")
            .or_else(|| qi.get("remaining_fraction"))
            .and_then(Value::as_f64)
        {
            Some(f) => f,
            // Proto3 归零省略 remainingFraction 时若仍携带 resetTime，按 0% 耗尽处理
            None if reset_at.is_some() => 0.0,
            None => continue,
        };
        let pct = (frac.clamp(0.0, 1.0) * 100.0).round() as i32;
        let reset_hint = reset_at
            .as_deref()
            .and_then(|iso| format_reset_countdown(iso, now_ts));
        let win_tag = infer_quota_window_tag("", reset_at.as_deref(), now_ts);
        let period = match win_tag {
            Some("7d") => Some("weekly"),
            Some("5h") => Some("5h"),
            _ => None,
        };

        let lower = model_id.to_ascii_lowercase();
        let display_lower = meta
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let combined = format!("{lower} {display_lower}");

        // 排除补全/生图/向量等非主力对话模型；兼容 Gemini 4 (neon/carbon/hydrogen)、Gemini 3 与 Gemini 2.5 主力模型
        let is_non_chat_aux = lower.starts_with("tab_")
            || combined.contains("image")
            || combined.contains("imagen")
            || combined.contains("veo")
            || combined.contains("embedding")
            || combined.contains("nano-banana")
            || combined.contains("nano banana");
        if is_non_chat_aux {
            continue;
        }

        let (key, label) = if combined.contains("claude") {
            match period {
                Some("weekly") => ("claude:weekly", "Claude · 7d"),
                _ => ("claude:5h", "Claude · 5h"),
            }
        } else if combined.contains("gemini") {
            match period {
                Some("weekly") => ("gemini:weekly", "Gemini · 7d"),
                _ => ("gemini:5h", "Gemini · 5h"),
            }
        } else {
            continue;
        };

        let (final_reset_at, final_reset_hint) =
            if is_full_lazy_window_placeholder(pct, period, reset_at.as_deref(), now_ts) {
                (None, Some("满额待用".to_string()))
            } else {
                (reset_at, reset_hint)
            };

        let cand = AccountQuotaBucket {
            key: key.to_string(),
            label: label.to_string(),
            period: period.map(str::to_string),
            remaining_percent: pct,
            reset_at: final_reset_at,
            reset_hint: final_reset_hint,
            blocked_by_weekly: false,
            tone: tone_for_remaining_percent(pct),
        };
        merged
            .entry(key.to_string())
            .and_modify(|existing| {
                if cand.remaining_percent < existing.remaining_percent {
                    *existing = cand.clone();
                }
            })
            .or_insert(cand);
    }

    let mut list: Vec<AccountQuotaBucket> = merged.into_values().collect();
    list.sort_by(|a, b| canonical_bucket_rank(&a.key).cmp(&canonical_bucket_rank(&b.key)));
    apply_weekly_exhaustion_blocking(&mut list);
    list.truncate(4);
    list
}

/// 默认 Google 安全验证入口（当上游未返回具体验证 URL 或 URL 未通过白名单校验时安全回退）
pub const DEFAULT_GOOGLE_VERIFY_URL: &str = "https://accounts.google.com/";

/// Antigravity / Cloud Code 协议层精细探测结果
#[derive(Debug, Clone)]
pub enum AgyCloudCodeProbeOutcome {
    /// 正常获取到套餐等级与官方配额快照（auto_onboarded 表示本次探测自动静默完成了新号 onboardUser 开通）
    Healthy {
        snapshot: AccountQuotaSnapshot,
        auto_onboarded: bool,
    },
    /// Google Cloud Code 要求完成账号安全/手机号/年龄/条款验证后方可使用
    VerifyRequired {
        reason_code: String,
        message: String,
        validation_url: String,
    },
    /// 当前绑定出口节点所在国家/地区不受 Google Cloud Code 支持
    RegionBlocked {
        reason_code: String,
        message: String,
    },
    /// 账号被 Google 明确停用或封禁
    Banned {
        message: String,
    },
    /// 临时网络超时、5xx 或无有效数据（不覆盖已有健康状态）
    Unavailable(String),
}

/// 严格校验并清洗上游返回的 Google 验证 URL：
/// - 仅允许 `https://` 且主机名为 `google.com` 或 `*.google.com`
/// - 拒绝包含控制字符、空白、引号或用户名密码的畸形/注入链接
/// - 校验不通过时安全回退至 `https://accounts.google.com/`
pub fn sanitize_google_validation_url(raw: Option<&str>) -> String {
    try_validate_google_https_url(raw).unwrap_or_else(|| DEFAULT_GOOGLE_VERIFY_URL.to_string())
}

fn try_validate_google_https_url(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '"' | '\'' | '<' | '>' | '\\' | '`')
        })
    {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let is_official_google = host == "google.com" || host.ends_with(".google.com");
    if !is_official_google {
        return None;
    }
    Some(parsed.as_str().to_string())
}

fn extract_first_google_url_from_text(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(idx) = rest.find("https://") {
        let cand_slice = &rest[idx..];
        let end = cand_slice
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '}' | ',' | ';')
            })
            .unwrap_or(cand_slice.len());
        let candidate = cand_slice[..end].trim_end_matches('.');
        if let Some(valid) = try_validate_google_https_url(Some(candidate)) {
            return Some(valid);
        }
        rest = &cand_slice[8..];
    }
    None
}

fn truncate_inline_summary(text: &str, max_chars: usize) -> String {
    let cleaned: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = cleaned.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn build_verify_required_message(reason_code: &str, raw_msg: &str) -> String {
    let ru = reason_code.to_ascii_uppercase();
    let ml = raw_msg.to_ascii_lowercase();
    if ru.contains("PHONE") || ml.contains("phone") {
        "Google 要求完成手机号安全验证后方可恢复 Cloud Code 配额与对话".to_string()
    } else if ru.contains("AGE") || ml.contains("age") {
        "Google 要求完成账号年龄核验后方可使用 Antigravity 服务".to_string()
    } else if ru.contains("TOS") || ru.contains("TERMS") || ru.contains("CONSENT") || ml.contains("terms of service") {
        "Google 要求确认服务条款或安全授权后方可激活 Cloud Code 资格".to_string()
    } else if ru.contains("APPEAL") || ml.contains("appeal") {
        "Google 限制了当前账号的 Cloud Code 资格，需通过官方页面完成身份核验或申诉".to_string()
    } else if !raw_msg.trim().is_empty() {
        let brief = truncate_inline_summary(raw_msg, 120);
        format!("Google Cloud Code 要求完成账号安全验证后方可使用（{brief}）")
    } else {
        "Google Cloud Code 要求完成账号安全验证后方可使用".to_string()
    }
}

fn classify_cloudcode_restriction(
    status: u16,
    reason_code_opt: Option<&str>,
    raw_msg: &str,
    candidate_urls: &[String],
) -> Option<AgyCloudCodeProbeOutcome> {
    let reason_code = reason_code_opt.unwrap_or("").trim();
    let reason_upper = reason_code.to_ascii_uppercase();
    let msg_lower = raw_msg.to_ascii_lowercase();

    // 在所有合法官方 URL 中优先挑选非首页的精准验证链接
    let validated_urls: Vec<String> = candidate_urls
        .iter()
        .filter_map(|u| try_validate_google_https_url(Some(u)))
        .collect();
    let preferred_url = validated_urls
        .iter()
        .find(|u| {
            let ul = u.to_ascii_lowercase();
            ul.contains("accounts.google.com")
                || ul.contains("verify")
                || ul.contains("validation")
                || ul.contains("challenge")
                || ul.contains("appeal")
        })
        .or_else(|| validated_urls.first())
        .cloned()
        .or_else(|| extract_first_google_url_from_text(raw_msg));

    let has_specific_verify_url = preferred_url
        .as_deref()
        .is_some_and(|u| u.trim_end_matches('/') != DEFAULT_GOOGLE_VERIFY_URL.trim_end_matches('/'));

    let is_region_blocked = reason_upper.contains("REGION_NOT_SUPPORTED")
        || reason_upper.contains("LOCATION_NOT_SUPPORTED")
        || reason_upper.contains("UNSUPPORTED_COUNTRY")
        || reason_upper.contains("UNSUPPORTED_LOCATION")
        || reason_upper.contains("GEO_RESTRICTED")
        || reason_upper.contains("COUNTRY_NOT_SUPPORTED")
        || reason_upper.contains("UNSUPPORTED_REGION")
        || msg_lower.contains("location is not supported")
        || msg_lower.contains("not available in your country")
        || msg_lower.contains("not available in your region")
        || msg_lower.contains("region is not supported")
        || msg_lower.contains("unsupported country")
        || msg_lower.contains("unsupported location");

    if is_region_blocked && !has_specific_verify_url {
        let code = if reason_code.is_empty() {
            "REGION_NOT_SUPPORTED".to_string()
        } else {
            reason_code.to_string()
        };
        return Some(AgyCloudCodeProbeOutcome::RegionBlocked {
            reason_code: code,
            message: "当前出口节点所在地区不受 Google Cloud Code 支持，请切换美/日/新等支持地区节点后自动复检".to_string(),
        });
    }

    let is_verify_required = has_specific_verify_url
        || reason_upper.contains("VALIDATION_REQUIRED")
        || reason_upper.contains("VERIFY")
        || reason_upper.contains("VERIFICATION")
        || reason_upper.contains("PHONE")
        || reason_upper.contains("IDENTITY")
        || reason_upper.contains("AGE_VERIFICATION")
        || reason_upper.contains("CAPTCHA")
        || reason_upper.contains("CHALLENGE")
        || reason_upper.contains("TOS_ACCEPTANCE")
        || reason_upper.contains("TERMS_OF_SERVICE")
        || reason_upper.contains("CONSENT_REQUIRED")
        || reason_upper.contains("ACCOUNT_RESTRICTED")
        || msg_lower.contains("verify your account")
        || msg_lower.contains("validation required")
        || msg_lower.contains("account verification")
        || msg_lower.contains("phone verification")
        || msg_lower.contains("verify your identity")
        || msg_lower.contains("complete verification")
        || msg_lower.contains("age verification")
        || msg_lower.contains("accept the terms");

    if is_verify_required {
        let code = if reason_code.is_empty() {
            "VALIDATION_REQUIRED".to_string()
        } else {
            reason_code.to_string()
        };
        let validation_url = sanitize_google_validation_url(preferred_url.as_deref());
        return Some(AgyCloudCodeProbeOutcome::VerifyRequired {
            message: build_verify_required_message(&code, raw_msg),
            reason_code: code,
            validation_url,
        });
    }

    let is_banned = reason_upper.contains("ACCOUNT_DISABLED")
        || reason_upper.contains("ACCOUNT_SUSPENDED")
        || reason_upper.contains("USER_SUSPENDED")
        || reason_upper.contains("TOS_VIOLATION")
        || reason_upper.contains("ABUSE_DETECTED")
        || msg_lower.contains("account has been disabled")
        || msg_lower.contains("account is suspended")
        || msg_lower.contains("permanently disabled");

    if is_banned {
        let brief = truncate_inline_summary(raw_msg, 120);
        let msg = if brief.is_empty() {
            "该 Google 账号已被停用或限制访问 Cloud Code 服务".to_string()
        } else {
            format!("该 Google 账号已被停用或封禁（{brief}）")
        };
        return Some(AgyCloudCodeProbeOutcome::Banned { message: msg });
    }

    if status == 403 {
        let code = if reason_code.is_empty() {
            "PERMISSION_DENIED".to_string()
        } else {
            reason_code.to_string()
        };
        return Some(AgyCloudCodeProbeOutcome::VerifyRequired {
            message: build_verify_required_message(&code, raw_msg),
            reason_code: code,
            validation_url: DEFAULT_GOOGLE_VERIFY_URL.to_string(),
        });
    }

    None
}

/// 解析 Cloud Code 非 2xx 错误响应（403 / 400 / 451），提取需要验证、地区受限或封禁状态
pub fn parse_cloudcode_error_outcome(status: u16, body: &str) -> Option<AgyCloudCodeProbeOutcome> {
    if !matches!(status, 400 | 403 | 451) {
        return None;
    }

    let mut reason_code: Option<String> = None;
    let mut raw_msg = String::new();
    let mut candidate_urls: Vec<String> = Vec::new();

    if let Ok(val) = serde_json::from_str::<Value>(body) {
        let err_obj = val.get("error").unwrap_or(&val);
        if let Some(m) = err_obj.get("message").and_then(Value::as_str) {
            raw_msg = m.trim().to_string();
        }
        if let Some(s) = err_obj.get("status").and_then(Value::as_str) {
            let st = s.trim();
            if !st.is_empty() && st != "PERMISSION_DENIED" {
                reason_code = Some(st.to_string());
            }
        }

        if let Some(details) = err_obj.get("details").and_then(Value::as_array) {
            for item in details {
                if let Some(r) = item.get("reason").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    reason_code = Some(r.to_string());
                }
                if let Some(meta) = item.get("metadata").and_then(Value::as_object) {
                    for key in [
                        "validation_url",
                        "validationUrl",
                        "verify_url",
                        "verifyUrl",
                        "appeal_url",
                        "appealUrl",
                        "next_step_url",
                        "url",
                    ] {
                        if let Some(u) = meta.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                            candidate_urls.push(u.to_string());
                        }
                    }
                }
                if let Some(links) = item.get("links").and_then(Value::as_array) {
                    for link in links {
                        if let Some(u) = link.get("url").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                            candidate_urls.push(u.to_string());
                        }
                    }
                }
            }
        }
    } else {
        raw_msg = truncate_inline_summary(body, 200);
    }

    classify_cloudcode_restriction(status, reason_code.as_deref(), &raw_msg, &candidate_urls)
}

/// 当 loadCodeAssist 返回 200 OK 但账号尚未开通（无 currentTier / paidTier / cloudaicompanionProject）时，
/// 从 allowedTiers 中挑选默认或首个 tierId 供静默调用 v1internal:onboardUser
pub fn parse_cloudcode_load_assist_onboarding_candidate(body: &str) -> Option<String> {
    let val = serde_json::from_str::<Value>(body).ok()?;
    let (tier, _, project_id) = parse_cloudcode_load_assist(body);
    if tier.is_some() || project_id.is_some() {
        return None;
    }
    let allowed = val.get("allowedTiers").and_then(Value::as_array)?;
    if allowed.is_empty() {
        return None;
    }
    if let Some(default_id) = allowed.iter().find_map(|item| {
        let is_def = item
            .get("isDefault")
            .or_else(|| item.get("is_default"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_def {
            item.get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        } else {
            None
        }
    }) {
        return Some(default_id);
    }
    allowed.iter().find_map(|item| {
        item.get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

/// 当 loadCodeAssist 返回 200 OK 但无已开通层级与 allowedTiers 时，解析 ineligibleTiers 中的验证/地区受限诊断
pub fn parse_cloudcode_load_assist_ineligible(body: &str) -> Option<AgyCloudCodeProbeOutcome> {
    let val = serde_json::from_str::<Value>(body).ok()?;
    let (tier, _, project_id) = parse_cloudcode_load_assist(body);
    if tier.is_some() || project_id.is_some() {
        return None;
    }
    let ineligible = val.get("ineligibleTiers").and_then(Value::as_array)?;
    for item in ineligible {
        let reason_code = item
            .get("reasonCode")
            .or_else(|| item.get("reason_code"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let reason_msg = item
            .get("reasonMessage")
            .or_else(|| item.get("reason_message"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let mut urls = Vec::new();
        for k in [
            "validationUrl",
            "validation_url",
            "verifyUrl",
            "verify_url",
            "appealUrl",
            "appeal_url",
            "privacyNoticeUrl",
        ] {
            if let Some(u) = item.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                urls.push(u.to_string());
            }
        }
        if let Some(outcome) = classify_cloudcode_restriction(200, reason_code, reason_msg, &urls) {
            return Some(outcome);
        }
    }
    None
}

fn extract_onboard_operation_project(body: &str) -> (bool, Option<String>, Option<String>) {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return (false, None, None);
    };
    let done = val.get("done").and_then(Value::as_bool).unwrap_or(true);
    let op_name = val
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let project_id = val
        .get("response")
        .and_then(|r| r.get("cloudaicompanionProject"))
        .and_then(|p| match p {
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            Value::Object(o) => o
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            _ => None,
        });
    (done, op_name, project_id)
}

/// 经由目标账号专属绑定节点精细探测 Google Cloud Code 账号状态、自动静默开通新号并拉取官方配额
pub async fn probe_antigravity_cloudcode_state(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    access_token: &str,
) -> AgyCloudCodeProbeOutcome {
    probe_antigravity_cloudcode_state_with_endpoints(
        connector,
        relay_node,
        landing_node,
        settings,
        access_token,
        CLOUDCODE_ENDPOINTS,
        false,
    )
    .await
}

/// 支持自定义端点与本地环回 Mock HTTP 的底层探测实现（供生产调用及单元测试/集成测试复用）
#[allow(clippy::too_many_arguments)]
pub async fn probe_antigravity_cloudcode_state_with_endpoints(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    access_token: &str,
    endpoints: &[&str],
    allow_loopback_http: bool,
) -> AgyCloudCodeProbeOutcome {
    if access_token.trim().is_empty() {
        return AgyCloudCodeProbeOutcome::Unavailable("缺少有效的 Access Token".to_string());
    }
    let (os, arch, platform) = cloudcode_os_arch();
    let auth_header = format!("Bearer {}", access_token.trim());
    let load_ua = format!(
        "antigravity/{AGY_CLOUDCODE_IDE_VERSION} {os}/{arch} google-api-nodejs-client/10.3.0"
    );
    let cc_ua = format!(
        "antigravity/{AGY_CLOUDCODE_IDE_VERSION} (aidev_client; os_type={os}; arch={arch}; cl={AGY_CLOUDCODE_CL})"
    );
    let load_metadata = json!({
        "ideName": "antigravity",
        "ideType": "ANTIGRAVITY",
        "ideVersion": AGY_CLOUDCODE_IDE_VERSION,
        "platform": platform
    });
    let load_body = json!({ "metadata": load_metadata }).to_string();

    let load_headers = [
        ("Authorization", auth_header.as_str()),
        ("User-Agent", load_ua.as_str()),
        ("X-Goog-Api-Client", "gl-node/22.21.1"),
    ];
    let cc_headers = [
        ("Authorization", auth_header.as_str()),
        ("User-Agent", cc_ua.as_str()),
    ];

    let mut plan_tier: Option<String> = None;
    let mut plan_label: Option<String> = None;
    let mut subscription_expires_at: Option<String> = None;
    let mut project_id: Option<String> = None;
    let mut active_endpoint: Option<&str> = None;
    let mut auto_onboarded = false;
    let mut deterministic_block: Option<AgyCloudCodeProbeOutcome> = None;
    let mut last_err_detail: Option<String> = None;

    for ep in endpoints {
        let ep_clean = ep.trim_end_matches('/');
        let url = format!("{ep_clean}/v1internal:loadCodeAssist");
        match http_json_over_node_with_options(
            connector,
            relay_node,
            landing_node,
            settings,
            "POST",
            &url,
            &load_headers,
            Some(("application/json", &load_body)),
            10,
            allow_loopback_http,
        )
        .await
        {
            Ok((status, body)) if (200..300).contains(&status) => {
                let (mut t, mut l, mut p) = parse_cloudcode_load_assist(&body);
                if subscription_expires_at.is_none() {
                    subscription_expires_at = extract_cloudcode_subscription_expiry(&body);
                }

                // 若新号首次进入尚未开通（无 currentTier / project_id），尝试免打扰静默调用 onboardUser
                if t.is_none() && p.is_none() {
                    if let Some(tier_id) = parse_cloudcode_load_assist_onboarding_candidate(&body) {
                        let onboard_url = format!("{ep_clean}/v1internal:onboardUser");
                        let onboard_body = json!({
                            "tierId": tier_id,
                            "metadata": load_metadata
                        })
                        .to_string();
                        if let Ok((ob_status, ob_body)) = http_json_over_node_with_options(
                            connector,
                            relay_node,
                            landing_node,
                            settings,
                            "POST",
                            &onboard_url,
                            &load_headers,
                            Some(("application/json", &onboard_body)),
                            8,
                            allow_loopback_http,
                        )
                        .await
                        {
                            if (200..300).contains(&ob_status) {
                                let (mut done, op_name, mut ob_proj) =
                                    extract_onboard_operation_project(&ob_body);
                                if !done {
                                    if let Some(op) = op_name.as_deref() {
                                        let safe_op = op.trim_start_matches('/');
                                        if !safe_op.is_empty() && !safe_op.contains("..") {
                                            for _ in 0..2 {
                                                tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                                                let poll_url = format!("{ep_clean}/v1internal/{safe_op}");
                                                if let Ok((ps, pb)) = http_json_over_node_with_options(
                                                    connector,
                                                    relay_node,
                                                    landing_node,
                                                    settings,
                                                    "GET",
                                                    &poll_url,
                                                    &load_headers,
                                                    None,
                                                    5,
                                                    allow_loopback_http,
                                                )
                                                .await
                                                {
                                                    if (200..300).contains(&ps) {
                                                        let (d2, _, p2) = extract_onboard_operation_project(&pb);
                                                        if p2.is_some() {
                                                            ob_proj = p2;
                                                        }
                                                        if d2 {
                                                            done = true;
                                                            break;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                if done || ob_proj.is_some() {
                                    auto_onboarded = true;
                                    if ob_proj.is_some() {
                                        p = ob_proj;
                                    }
                                    if let Ok((rs, rb)) = http_json_over_node_with_options(
                                        connector,
                                        relay_node,
                                        landing_node,
                                        settings,
                                        "POST",
                                        &url,
                                        &load_headers,
                                        Some(("application/json", &load_body)),
                                        6,
                                        allow_loopback_http,
                                    )
                                    .await
                                    {
                                        if (200..300).contains(&rs) {
                                            let (t2, l2, p2) = parse_cloudcode_load_assist(&rb);
                                            if t2.is_some() {
                                                t = t2;
                                                l = l2;
                                            }
                                            if p2.is_some() {
                                                p = p2;
                                            }
                                        }
                                    }
                                    if t.is_none() {
                                        if let Some((nt, nl)) = normalize_google_plan_tier(Some(&tier_id), None) {
                                            t = Some(nt);
                                            l = Some(nl);
                                        }
                                    }
                                }
                            } else if let Some(block) = parse_cloudcode_error_outcome(ob_status, &ob_body) {
                                deterministic_block = Some(block);
                            }
                        }
                    } else if let Some(ineligible) = parse_cloudcode_load_assist_ineligible(&body) {
                        return ineligible;
                    }
                }

                plan_tier = t;
                plan_label = l;
                project_id = p;
                active_endpoint = Some(ep_clean);
                // 若 200 OK 成功拿到层级或项目，清除旧端点可能产生的误判阻断
                if plan_tier.is_some() || project_id.is_some() {
                    deterministic_block = None;
                }
                break;
            }
            Ok((status, body)) => {
                if let Some(block) = parse_cloudcode_error_outcome(status, &body) {
                    if deterministic_block.is_none() {
                        deterministic_block = Some(block);
                    }
                } else {
                    last_err_detail = Some(format!("loadCodeAssist HTTP {status}"));
                }
            }
            Err(e) => {
                last_err_detail = Some(e.to_string());
            }
        }
    }

    // 若 loadCodeAssist 全部未返回 200 且捕获到确定性的验证/地区/封禁响应，优先短路上报，避免继续无意义撞接口
    if active_endpoint.is_none() {
        if let Some(block) = deterministic_block {
            return block;
        }
    }

    let mut ordered_eps: Vec<&str> = Vec::with_capacity(endpoints.len());
    if let Some(ep) = active_endpoint {
        ordered_eps.push(ep);
    }
    for ep in endpoints {
        let ep_clean = ep.trim_end_matches('/');
        if !ordered_eps.contains(&ep_clean) {
            ordered_eps.push(ep_clean);
        }
    }

    let proj_body = match project_id.as_deref() {
        Some(pid) if pid != "aicode-consumers" => json!({ "project": pid }).to_string(),
        _ => "{}".to_string(),
    };
    let now_ts = Utc::now().timestamp();

    // 1. 优先拉取 v1internal:retrieveUserQuotaSummary（官方权威 5h + 7d 分组配额：gemini + 3p/claude）
    let mut buckets = Vec::new();
    let mut source_tag = "cloudcode_summary";
    // 仅当上游明确返回 404/405/501（接口下线/不支持）或 200 空数据时，才允许降级至 fetchAvailableModels；
    // 若遇代理瞬时超时、TLS 抖动或 5xx，严禁降级拉取缺少 7d 周配额的残缺 5h 模型快照覆盖旧缓存。
    let mut summary_allows_models_fallback = false;
    for ep in &ordered_eps {
        let summary_url = format!("{ep}/v1internal:retrieveUserQuotaSummary");
        match http_json_over_node_with_options(
            connector,
            relay_node,
            landing_node,
            settings,
            "POST",
            &summary_url,
            &cc_headers,
            Some(("application/json", &proj_body)),
            10,
            allow_loopback_http,
        )
        .await
        {
            Ok((status, body)) => {
                if (200..300).contains(&status) {
                    let parsed = parse_cloudcode_quota_summary(&body, now_ts);
                    if !parsed.is_empty() {
                        buckets = parsed;
                        break;
                    }
                    summary_allows_models_fallback = true;
                } else if matches!(status, 404 | 405 | 501) {
                    summary_allows_models_fallback = true;
                } else if deterministic_block.is_none() {
                    if let Some(block) = parse_cloudcode_error_outcome(status, &body) {
                        deterministic_block = Some(block);
                    } else {
                        last_err_detail = Some(format!("retrieveUserQuotaSummary HTTP {status}"));
                    }
                }
            }
            Err(e) => {
                last_err_detail = Some(format!("retrieveUserQuotaSummary 失败: {e}"));
            }
        }
    }

    // 2. 仅在 retrieveUserQuotaSummary 明确不支持或返回空数据时，才回退到 v1internal:fetchAvailableModels
    if buckets.is_empty() && summary_allows_models_fallback {
        source_tag = "cloudcode_models";
        for ep in &ordered_eps {
            let models_url = format!("{ep}/v1internal:fetchAvailableModels");
            if let Ok((status, body)) = http_json_over_node_with_options(
                connector,
                relay_node,
                landing_node,
                settings,
                "POST",
                &models_url,
                &cc_headers,
                Some(("application/json", &proj_body)),
                8,
                allow_loopback_http,
            )
            .await
            {
                if (200..300).contains(&status) {
                    let parsed = parse_cloudcode_available_models(&body, now_ts);
                    if !parsed.is_empty() {
                        buckets = parsed;
                        break;
                    }
                } else if deterministic_block.is_none() {
                    if let Some(block) = parse_cloudcode_error_outcome(status, &body) {
                        deterministic_block = Some(block);
                    }
                }
            }
        }
    }

    // 若既无任何配额桶又触发了确定性 403 验证/地区/封禁阻断，直接返回该阻断结论（防止有旧 plan_tier 但配额接口已锁死）
    if buckets.is_empty() {
        if let Some(block) = deterministic_block {
            return block;
        }
    }

    if plan_tier.is_none() && buckets.is_empty() {
        return AgyCloudCodeProbeOutcome::Unavailable(
            last_err_detail.unwrap_or_else(|| "Cloud Code 暂未返回套餐与配额数据".to_string()),
        );
    }

    AgyCloudCodeProbeOutcome::Healthy {
        snapshot: AccountQuotaSnapshot {
            plan_tier,
            plan_label,
            subscription_expires_at,
            buckets,
            source: source_tag.to_string(),
            fetched_at: Some(chrono::Local::now().fixed_offset()),
            error: None,
        },
        auto_onboarded,
    }
}

/// 经由目标账号专属绑定节点查询 Google Cloud Code 实时订阅等级（ULTRA/PRO/FREE）与官方分组配额（向后兼容包装）
pub async fn fetch_antigravity_plan_and_quota(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    access_token: &str,
) -> Option<AccountQuotaSnapshot> {
    match probe_antigravity_cloudcode_state(
        connector,
        relay_node,
        landing_node,
        settings,
        access_token,
    )
    .await
    {
        AgyCloudCodeProbeOutcome::Healthy { snapshot, .. } => Some(snapshot),
        _ => None,
    }
}

/// 从粘贴的完整回调 URL 或裸授权码中提取 (code, state_opt)
/// 解析手动粘贴或环回接收到的 OAuth 回调内容（对标 cockpit-tools）：
/// 支持完整 URL（http://localhost:port/oauth-callback?state=...&code=...）、相对路径（/oauth-callback?...）、
/// 纯查询串（state=...&code=... 或 ?code=...）以及裸授权码（4/0A...）。
pub fn parse_manual_oauth_callback(input: &str) -> Result<(String, Option<String>), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("请输入回调 URL 或授权码".to_string());
    }

    let url_candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.to_string())
    } else if trimmed.starts_with('/') {
        Some(format!("http://localhost{trimmed}"))
    } else if trimmed.starts_with('?')
        || trimmed.contains("code=")
        || trimmed.contains("error=")
        || trimmed.contains("state=")
    {
        Some(format!(
            "http://localhost/oauth-callback?{}",
            trimmed.trim_start_matches('?')
        ))
    } else {
        None
    };

    if let Some(raw_url) = url_candidate {
        let parsed = Url::parse(&raw_url).map_err(|_| "无效的回调 URL 格式".to_string())?;
        let mut code = None;
        let mut state = None;
        let mut err = None;
        let mut err_desc = None;
        for (k, v) in parsed.query_pairs() {
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            if k == "code" && code.is_none() {
                code = Some(val.to_string());
            } else if k == "state" && state.is_none() {
                state = Some(val.to_string());
            } else if k == "error" && err.is_none() {
                err = Some(val.to_string());
            } else if k == "error_description" && err_desc.is_none() {
                err_desc = Some(val.to_string());
            }
        }
        if let Some(e) = err {
            let detail = err_desc
                .map(|d| format!("{e}: {d}"))
                .unwrap_or(e);
            return Err(format!("Google 授权被拒绝或取消: {detail}"));
        }
        let c = code.ok_or_else(|| "回调 URL 中未找到 code 参数".to_string())?;
        return Ok((c, state));
    }
    Ok((trimmed.to_string(), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totp_rfc6238_test_vector_and_uri_normalization() {
        // RFC 6238 / RFC 4226 经典 Base32 密钥 "12345678901234567890" => GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let (code_59, rem_59) = generate_totp_at(secret, 59).expect("totp at 59");
        assert_eq!(code_59, "287082");
        assert_eq!(rem_59, 1);

        let (code_1111111109, _) = generate_totp_at(secret, 1111111109).expect("totp");
        assert_eq!(code_1111111109, "081804");

        // 支持 otpauth:// URI 与空格/小写格式
        let uri = "otpauth://totp/Google:test@gmail.com?secret=gezd-gnbv gy3t qojq gezd gnbv gy3t qojq&issuer=Google";
        let (code_uri, _) = generate_totp_at(uri, 59).expect("totp uri");
        assert_eq!(code_uri, "287082");

        // 拒绝非法 Base32 字符
        assert!(normalize_totp_secret("INVALID_1890!").is_err());
    }

    #[test]
    fn multi_format_import_parser_handles_rt_password_recovery_2fa_and_json() {
        let raw = r#"
# 注释行跳过
1//0gAlphaPureToken12345678901234567890
team.jp@gmail.com----P@ss1234!----backup.jp@outlook.com----JBSWY3DPEHPK3PXP----1//0gBetaToken99999999999999999999
simple.uk@gmail.com----MyPwd99----otpauth://totp/Google:simple?secret=GEZDGNBVGY3TQOJQ----1//0gGammaToken888888888888888888
only.email@gmail.com----NoRtPassword----JBSWY3DPEHPK3PXP
"#;
        let items = parse_account_import_batch(raw);
        assert_eq!(items.len(), 4);

        assert!(items[0].valid);
        assert_eq!(items[0].refresh_token.as_deref(), Some("1//0gAlphaPureToken12345678901234567890"));
        assert!(items[0].email.is_none());

        assert!(items[1].valid);
        assert_eq!(items[1].email.as_deref(), Some("team.jp@gmail.com"));
        assert_eq!(items[1].account_password.as_deref(), Some("P@ss1234!"));
        assert_eq!(items[1].recovery_email.as_deref(), Some("backup.jp@outlook.com"));
        assert_eq!(items[1].totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));
        assert_eq!(items[1].refresh_token.as_deref(), Some("1//0gBetaToken99999999999999999999"));

        assert!(items[2].valid);
        assert_eq!(items[2].email.as_deref(), Some("simple.uk@gmail.com"));
        assert_eq!(items[2].account_password.as_deref(), Some("MyPwd99"));
        assert_eq!(items[2].totp_secret.as_deref(), Some("GEZDGNBVGY3TQOJQ"));

        assert!(!items[3].valid);
        assert_eq!(items[3].email.as_deref(), Some("only.email@gmail.com"));
        assert_eq!(items[3].totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));

        // JSON 数组兼容（含 two_factor_secret / account_password / pending_oauth）
        let json_raw = r#"[
            {"email":"json@gmail.com","refresh_token":"1//0gJsonToken12345678901234567890","password":"JsonPwd!","2fa":"JBSWY3DPEHPK3PXP","recovery_email":"rec@outlook.com"},
            {"email":"ng@gmail.com","refresh_token":"1//0gTwoFactorToken12345678901234","two_factor_secret":"gezdgnbvgy3tqojq","account_password":"3kPassWord9d"},
            {"email":"pending@gmail.com","pending_oauth":true}
        ]"#;
        let json_items = parse_account_import_batch(json_raw);
        assert_eq!(json_items.len(), 3);
        assert!(json_items[0].valid);
        assert_eq!(json_items[0].account_password.as_deref(), Some("JsonPwd!"));
        assert_eq!(json_items[0].totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));
        assert_eq!(json_items[0].recovery_email.as_deref(), Some("rec@outlook.com"));

        assert!(json_items[1].valid);
        assert_eq!(json_items[1].account_password.as_deref(), Some("3kPassWord9d"));
        assert_eq!(json_items[1].totp_secret.as_deref(), Some("GEZDGNBVGY3TQOJQ"));

        assert!(!json_items[2].valid);
        assert!(json_items[2].error.as_deref().unwrap_or("").contains("pending_oauth"));
    }

    #[test]
    fn credential_payload_roundtrip_windows_limit_and_atomic_write() {
        let big_id_token = "e".repeat(2600);
        let bundle = AntigravityTokenBundle {
            access_token: "ya29.test-access-token".to_string(),
            token_type: "Bearer".to_string(),
            refresh_token: "1//0gRoundTripRefreshToken1234567890".to_string(),
            expiry: "2026-12-02T03:00:00Z".to_string(),
            expiry_timestamp: 1_796_180_400,
            id_token: Some(big_id_token),
            email: Some("native.user@gmail.com".to_string()),
        };

        // 开启 2500 B 上限时自动省略超大 id_token 瘦身，但必须保留 id_token_email 真实邮箱
        let compact = build_antigravity_credential_payload(&bundle, Some(WINDOWS_CRED_MAX_BYTES))
            .expect("compact payload");
        assert!(compact.len() <= WINDOWS_CRED_MAX_BYTES);
        let parsed = parse_antigravity_credential_payload(&compact).expect("parse compact");
        assert_eq!(parsed.refresh_token, bundle.refresh_token);
        assert!(parsed.id_token.is_none());
        assert_eq!(parsed.email.as_deref(), Some("native.user@gmail.com"));

        // 验证原生 Antigravity 2.x 凭据（无 id_token，仅有顶层 id_token_email）可准确识别邮箱
        let native_win = br#"{"token":{"access_token":"ya29.old","token_type":"Bearer","refresh_token":"1//0gNativeRT1234567890","expiry":"2026-12-02T04:04:48Z"},"auth_method":"consumer","id_token_email":"kanpianshi@gmail.com","writer_id":"test"}"#;
        let parsed_native = parse_antigravity_credential_payload(native_win).expect("parse native");
        assert_eq!(parsed_native.email.as_deref(), Some("kanpianshi@gmail.com"));
        assert!(parsed_native.id_token.is_none());

        // 原子写入至临时主目录并回读验证
        let tmp = tempfile::tempdir().expect("tempdir");
        let written = write_local_antigravity_credential(&bundle, Some(tmp.path()), false)
            .expect("write local fallback");
        assert!(written.iter().any(|s| s.contains("jetski-standalone-oauth-token")));

        let read_back = read_local_antigravity_credential(Some(tmp.path()), false)
            .expect("read back")
            .expect("exists");
        assert_eq!(read_back.refresh_token, bundle.refresh_token);
        assert_eq!(read_back.access_token, bundle.access_token);
    }

    #[test]
    fn cloudcode_tier_and_model_quota_parser_extracts_ultra_pro_free_and_buckets() {
        let load_ultra = r#"{"paidTier":{"id":"g1-ultra-tier","name":"Google AI Ultra"},"cloudaicompanionProject":"proj-123"}"#;
        let (tier, label, proj) = parse_cloudcode_load_assist(load_ultra);
        assert_eq!(tier.as_deref(), Some("ULTRA"));
        assert_eq!(label.as_deref(), Some("Google AI Ultra"));
        assert_eq!(proj.as_deref(), Some("proj-123"));

        let load_pro = r#"{"currentTier":{"id":"g1-pro-tier","name":"Google AI Pro"}}"#;
        assert_eq!(parse_cloudcode_load_assist(load_pro).0.as_deref(), Some("PRO"));

        let load_free = r#"{"currentTier":{"id":"standard-tier"}}"#;
        assert_eq!(parse_cloudcode_load_assist(load_free).0.as_deref(), Some("FREE"));

        let now = 1_796_180_000i64;
        let models_json = r#"{
            "models": {
                "gemini-3-pro-high": { "quotaInfo": { "remainingFraction": 0.86, "resetTime": "2026-12-02T06:00:00Z" } },
                "claude-sonnet-4-5": { "quotaInfo": { "remainingFraction": 0.12, "resetTime": "2026-12-02T04:00:00Z" } }
            }
        }"#;
        let buckets = parse_cloudcode_available_models(models_json, now);
        assert_eq!(buckets.len(), 2);
        assert_eq!(buckets[0].key, "gemini:5h");
        assert_eq!(buckets[0].label, "Gemini · 5h");
        assert_eq!(buckets[0].remaining_percent, 86);
        assert_eq!(buckets[0].tone, "ok");
        assert_eq!(buckets[1].key, "claude:5h");
        assert_eq!(buckets[1].label, "Claude · 5h");
        assert_eq!(buckets[1].remaining_percent, 12);
        assert_eq!(buckets[1].tone, "critical");

        // 官方 retrieveUserQuotaSummary 格式：3p 映射 Claude、过滤退役 argon 桶、7d=0 联动阻断 5h
        let summary_json = r#"{
            "groups": [
                {
                    "displayName": "Gemini",
                    "buckets": [
                        { "bucketId": "gemini:5h", "window": "5h", "remainingFraction": 0.92, "resetTime": "2026-12-02T05:00:00Z" },
                        { "bucketId": "gemini:weekly", "window": "weekly", "remainingFraction": 0.74, "resetTime": "2026-12-08T00:00:00Z" }
                    ]
                },
                {
                    "displayName": "Third Party",
                    "buckets": [
                        { "bucketId": "3p:5h", "window": "5h", "remainingFraction": 1.0, "resetTime": "2026-12-02T05:00:00Z" },
                        { "bucketId": "3p:weekly", "window": "weekly", "remainingFraction": 0.0, "resetTime": "2026-12-08T00:00:00Z" }
                    ]
                },
                {
                    "displayName": "Argon",
                    "buckets": [
                        { "bucketId": "argon:weekly", "window": "weekly", "remainingFraction": 0.5, "resetTime": "2026-12-08T00:00:00Z" }
                    ]
                },
                {
                    "displayName": "Experimental",
                    "buckets": [
                        { "bucketId": "unknown:5h", "window": "5h", "remainingFraction": 1.0, "resetTime": "2026-12-02T05:00:00Z" },
                        { "bucketId": "tab_autocomplete:weekly", "window": "weekly", "remainingFraction": 0.9, "resetTime": "2026-12-08T00:00:00Z" }
                    ]
                }
            ]
        }"#;
        let sb = parse_cloudcode_quota_summary(summary_json, now);
        assert_eq!(sb.len(), 4);
        assert!(sb.iter().all(|b| is_canonical_agy_quota_bucket_key(&b.key)));
        assert_eq!(sb[0].key, "gemini:5h");
        assert_eq!(sb[0].label, "Gemini · 5h");
        assert!(!sb[0].blocked_by_weekly);
        assert_eq!(sb[1].key, "gemini:weekly");
        assert_eq!(sb[1].label, "Gemini · 7d");
        assert_eq!(sb[2].key, "claude:5h");
        assert_eq!(sb[2].label, "Claude · 5h");
        assert!(sb[2].blocked_by_weekly);
        assert_eq!(sb[3].key, "claude:weekly");
        assert_eq!(sb[3].label, "Claude · 7d");
        assert_eq!(sb[3].remaining_percent, 0);

        // 满额 100% 且 Google 返回 `now + 5h00m` 惰性占位时，应收敛为「满额待用」而非误导性 5h00m 假倒计时
        let lazy_now = chrono::DateTime::parse_from_rfc3339("2026-12-09T04:29:06Z")
            .unwrap()
            .timestamp();
        let lazy_json = r#"{
            "buckets": [
                { "bucketId": "gemini:5h", "window": "5h", "remainingFraction": 1.0, "resetTime": "2026-12-09T09:29:06Z" },
                { "bucketId": "gemini:weekly", "window": "weekly", "remainingFraction": 0.67, "resetTime": "2026-12-13T08:09:14Z" },
                { "bucketId": "3p:5h", "window": "5h", "remainingFraction": 1.0 }
            ]
        }"#;
        let lazy_buckets = parse_cloudcode_quota_summary(lazy_json, lazy_now);
        assert_eq!(lazy_buckets[0].key, "gemini:5h");
        assert!(lazy_buckets[0].reset_at.is_none());
        assert_eq!(lazy_buckets[0].reset_hint.as_deref(), Some("满额待用"));
        assert_eq!(lazy_buckets[1].key, "gemini:weekly");
        assert!(lazy_buckets[1].reset_at.is_some());
        assert_eq!(lazy_buckets[1].reset_hint.as_deref(), Some("4d3h 重置"));
        assert_eq!(lazy_buckets[2].key, "claude:5h");
        assert_eq!(lazy_buckets[2].reset_hint.as_deref(), Some("满额待用"));
    }

    #[test]
    fn go_binary_scanner_extracts_exact_35_char_secret_without_swallowing_adjacent_strings() {
        // 模拟 Go 二进制 .rdata 字符串表：无 '\0' 分隔，35 字节凭据后紧跟 "https" / "cloudcode-pa"
        let prefix = ["GOC", "SPX-"].concat();
        let fake_sec1 = format!("{prefix}AbCdEfGhIjKlMnOpQrStUvWxYz12");
        let fake_sec2 = format!("{prefix}9876543210_-AbCdEfGhIjKlMnOp");
        assert_eq!(fake_sec1.len(), 35);
        assert_eq!(fake_sec2.len(), 35);
        let buf = format!(
            "runtime1071006060591-abcdefghijklmnopqrstuvwxyz012345.apps.googleusercontent.com{fake_sec1}https{fake_sec2}cloudcode-pa"
        );
        let mut ids = Vec::new();
        let mut secs = Vec::new();
        scan_bytes_for_google_oauth_tokens(buf.as_bytes(), &mut ids, &mut secs);
        assert_eq!(
            ids,
            vec!["1071006060591-abcdefghijklmnopqrstuvwxyz012345.apps.googleusercontent.com"]
        );
        assert_eq!(secs, vec![fake_sec1, fake_sec2]);
    }

    #[tokio::test]
    async fn http_response_reader_handles_chunked_content_length_and_rustls_unexpected_eof() {
        use std::pin::Pin;
        use std::task::{Context, Poll};
        use tokio::io::{AsyncRead, ReadBuf};

        struct UnexpectedEofStream {
            data: Vec<u8>,
            pos: usize,
        }
        impl AsyncRead for UnexpectedEofStream {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                if self.pos < self.data.len() {
                    let take = (self.data.len() - self.pos).min(buf.remaining());
                    buf.put_slice(&self.data[self.pos..self.pos + take]);
                    self.pos += take;
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "peer closed connection without sending TLS close_notify",
                    )))
                }
            }
        }

        // 1. 无 Content-Length / 无 chunked，响应体发完后直接触发 rustls UnexpectedEof -> 应正常返回完整响应
        let raw_close = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"access_token\":\"ok\"}";
        let mut s1 = UnexpectedEofStream { data: raw_close.to_vec(), pos: 0 };
        let got1 = read_http_response_bounded(&mut s1).await.expect("close-delimited eof ok");
        assert_eq!(got1, raw_close);

        // 2. 带 Content-Length -> 读满立即返回，根本不会触发后续 UnexpectedEof
        let raw_cl = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
        let mut s2 = UnexpectedEofStream { data: raw_cl.to_vec(), pos: 0 };
        let got2 = read_http_response_bounded(&mut s2).await.expect("content-length ok");
        assert_eq!(got2, raw_cl);

        // 3. Transfer-Encoding: chunked -> 读到 0\r\n\r\n 立即返回
        let raw_chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nb\r\n{\"ok\":true}\r\n0\r\n\r\n";
        let mut s3 = UnexpectedEofStream { data: raw_chunked.to_vec(), pos: 0 };
        let got3 = read_http_response_bounded(&mut s3).await.expect("chunked ok");
        assert_eq!(got3, raw_chunked);

        // 4. 响应头尚未收齐就断链 -> 必须继续报错
        let mut s4 = UnexpectedEofStream { data: b"HTTP/1.1 200".to_vec(), pos: 0 };
        assert!(read_http_response_bounded(&mut s4).await.is_err());
    }

    #[test]
    fn oauth_authorize_url_includes_aicode_scope_and_manual_callback_supports_all_forms() {
        let url = build_google_oauth_authorize_url(
            "1071006060591-demo.apps.googleusercontent.com",
            "http://localhost:54321/oauth-callback",
            "state-xyz",
        )
        .expect("auth url");
        assert!(url.contains("aicode"));
        assert!(url.contains("prompt=consent"));
        assert!(url.contains("access_type=offline"));
        assert!(url.contains("state=state-xyz"));

        // 完整回调 URL
        let (c1, s1) = parse_manual_oauth_callback(
            "http://localhost:54321/oauth-callback?state=st1&code=4%2F0Acode1",
        )
        .expect("full url");
        assert_eq!(c1, "4/0Acode1");
        assert_eq!(s1.as_deref(), Some("st1"));

        // 相对路径
        let (c2, s2) = parse_manual_oauth_callback("/oauth-callback?state=st2&code=code2")
            .expect("relative path");
        assert_eq!(c2, "code2");
        assert_eq!(s2.as_deref(), Some("st2"));

        // 纯查询串
        let (c3, s3) = parse_manual_oauth_callback("state=st3&code=code3").expect("query");
        assert_eq!(c3, "code3");
        assert_eq!(s3.as_deref(), Some("st3"));

        // 裸授权码
        let (c4, s4) = parse_manual_oauth_callback("4/0Arawcode").expect("raw code");
        assert_eq!(c4, "4/0Arawcode");
        assert!(s4.is_none());

        // Google 拒绝授权错误参数
        let err = parse_manual_oauth_callback(
            "http://localhost:54321/oauth-callback?error=access_denied&error_description=User%20cancelled",
        )
        .unwrap_err();
        assert!(err.contains("access_denied"));
    }

    #[test]
    fn sanitize_google_validation_url_enforces_strict_google_https_whitelist() {
        assert_eq!(
            sanitize_google_validation_url(Some(
                "https://accounts.google.com/v3/signin/challenge?id=abc"
            )),
            "https://accounts.google.com/v3/signin/challenge?id=abc"
        );
        assert_eq!(
            sanitize_google_validation_url(Some("https://myaccount.google.com/verify")),
            "https://myaccount.google.com/verify"
        );

        // 非 HTTPS / 伪造域名 / 命令注入 / 内嵌凭据全部安全回退默认官方入口
        for bad in [
            "http://accounts.google.com/verify",
            "https://evil-google.com/phish",
            "https://accounts.google.com.attacker.io/login",
            "javascript:alert(1)",
            "https://accounts.google.com/x\" --proxy-server=evil",
            "https://user:pass@accounts.google.com/verify",
            "https://accounts.google.com/line\nbreak",
            "",
        ] {
            assert_eq!(
                sanitize_google_validation_url(Some(bad)),
                DEFAULT_GOOGLE_VERIFY_URL,
                "should sanitize malicious url: {bad}"
            );
        }
    }

    #[test]
    fn parse_cloudcode_error_and_ineligible_classifies_verify_region_banned_and_onboarding() {
        // 1. 403 ErrorInfo 含合法 validation_url
        let verify_body = r#"{
            "error": {
                "code": 403,
                "message": "Verify your account to continue.",
                "status": "PERMISSION_DENIED",
                "details": [{
                    "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                    "reason": "VALIDATION_REQUIRED",
                    "metadata": {
                        "validation_url": "https://accounts.google.com/v3/signin/verify?token=ok"
                    }
                }]
            }
        }"#;
        match parse_cloudcode_error_outcome(403, verify_body).expect("verify outcome") {
            AgyCloudCodeProbeOutcome::VerifyRequired {
                reason_code,
                validation_url,
                ..
            } => {
                assert_eq!(reason_code, "VALIDATION_REQUIRED");
                assert_eq!(
                    validation_url,
                    "https://accounts.google.com/v3/signin/verify?token=ok"
                );
            }
            other => panic!("expected VerifyRequired, got {other:?}"),
        }

        // 2. 403 Help.links 含非法钓鱼 URL -> 必须清洗回退官方入口
        let phish_body = r#"{
            "error": {
                "code": 403,
                "message": "Phone verification required",
                "details": [{
                    "@type": "type.googleapis.com/google.rpc.Help",
                    "links": [{"url": "https://phish-google.com/steal"}]
                }]
            }
        }"#;
        match parse_cloudcode_error_outcome(403, phish_body).expect("phish sanitized") {
            AgyCloudCodeProbeOutcome::VerifyRequired { validation_url, .. } => {
                assert_eq!(validation_url, DEFAULT_GOOGLE_VERIFY_URL);
            }
            other => panic!("expected VerifyRequired, got {other:?}"),
        }

        // 3. 403 REGION_NOT_SUPPORTED
        let region_body = r#"{
            "error": {
                "code": 403,
                "message": "Your location is not supported for Cloud Code.",
                "details": [{
                    "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                    "reason": "REGION_NOT_SUPPORTED"
                }]
            }
        }"#;
        match parse_cloudcode_error_outcome(403, region_body).expect("region outcome") {
            AgyCloudCodeProbeOutcome::RegionBlocked { reason_code, .. } => {
                assert_eq!(reason_code, "REGION_NOT_SUPPORTED");
            }
            other => panic!("expected RegionBlocked, got {other:?}"),
        }

        // 4. 403 ACCOUNT_DISABLED
        let banned_body = r#"{
            "error": {
                "code": 403,
                "message": "This account has been disabled due to policy violation.",
                "details": [{
                    "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                    "reason": "ACCOUNT_DISABLED"
                }]
            }
        }"#;
        assert!(matches!(
            parse_cloudcode_error_outcome(403, banned_body),
            Some(AgyCloudCodeProbeOutcome::Banned { .. })
        ));

        // 5. 200 loadCodeAssist 未开通 allowedTiers -> 选出 isDefault 档位供自动 onboardUser
        let onboard_body = r#"{
            "allowedTiers": [
                {"id": "legacy-tier", "isDefault": false},
                {"id": "free-tier", "isDefault": true}
            ]
        }"#;
        assert_eq!(
            parse_cloudcode_load_assist_onboarding_candidate(onboard_body).as_deref(),
            Some("free-tier")
        );

        // 6. 200 loadCodeAssist ineligibleTiers 需年龄/身份验证
        let ineligible_body = r#"{
            "ineligibleTiers": [{
                "reasonCode": "AGE_VERIFICATION_REQUIRED",
                "reasonMessage": "Please complete age verification",
                "validationUrl": "https://myaccount.google.com/age-verification"
            }]
        }"#;
        match parse_cloudcode_load_assist_ineligible(ineligible_body).expect("ineligible") {
            AgyCloudCodeProbeOutcome::VerifyRequired {
                reason_code,
                validation_url,
                ..
            } => {
                assert_eq!(reason_code, "AGE_VERIFICATION_REQUIRED");
                assert_eq!(validation_url, "https://myaccount.google.com/age-verification");
            }
            other => panic!("expected VerifyRequired, got {other:?}"),
        }
    }

    #[test]
    fn cloudcode_authority_endpoint_proto3_zero_and_gemini4_fallback_guards() {
        // 1. 权威端点必须严格收口为 daily-cloudcode-pa，禁止回退 cloudcode-pa 导致全 100% 假配额污染
        assert_eq!(
            CLOUDCODE_ENDPOINTS,
            &["https://daily-cloudcode-pa.googleapis.com"]
        );

        let now = chrono::DateTime::parse_from_rfc3339("2026-12-09T13:00:00Z")
            .unwrap()
            .timestamp();

        // 2. Proto3 序列化省略 remainingFraction=0.0 时必须按 0% 保留，并触发周配额耗尽阻断 5h
        let proto3_zero_json = r#"{
            "groups": [
                {
                    "displayName": "Gemini Models",
                    "buckets": [
                        {
                            "bucketId": "gemini-weekly",
                            "displayName": "Weekly Limit Remaining",
                            "window": "weekly",
                            "resetTime": "2026-12-13T08:00:00Z"
                        },
                        {
                            "bucketId": "gemini-5h",
                            "displayName": "Five Hour Limit Remaining",
                            "window": "5h",
                            "resetTime": "2026-12-09T13:55:00Z",
                            "remainingFraction": 0.06
                        }
                    ]
                },
                {
                    "displayName": "Claude and GPT models",
                    "buckets": [
                        { "bucketId": "3p-weekly", "window": "weekly", "remainingFraction": 1 },
                        { "bucketId": "3p-5h", "window": "5h", "disabled": true }
                    ]
                }
            ]
        }"#;
        let buckets = parse_cloudcode_quota_summary(proto3_zero_json, now);
        let g_weekly = buckets.iter().find(|b| b.key == "gemini:weekly").expect("gemini:weekly");
        assert_eq!(g_weekly.remaining_percent, 0);
        assert_eq!(g_weekly.tone, "critical");
        assert_eq!(g_weekly.reset_at.as_deref(), Some("2026-12-13T08:00:00Z"));
        let g_5h = buckets.iter().find(|b| b.key == "gemini:5h").expect("gemini:5h");
        assert_eq!(g_5h.remaining_percent, 6);
        assert!(g_5h.blocked_by_weekly);
        assert_eq!(g_5h.tone, "critical");
        // disabled=true 且缺失 remainingFraction 的空桶仍被过滤
        assert!(buckets.iter().all(|b| b.key != "claude:5h"));

        // 3. fetchAvailableModels 兜底需兼容 Gemini 4 新命名（neon/carbon/hydrogen）与省略 0%，过滤生图/补全模型
        let g4_models_json = r#"{
            "models": {
                "gemini-4-neon-high": {
                    "displayName": "Gemini 4 Neon (High)",
                    "quotaInfo": { "remainingFraction": 0.43, "resetTime": "2026-12-13T08:00:00Z" }
                },
                "gemini-4-hydrogen-high": {
                    "displayName": "Gemini 4 Hydrogen (High)",
                    "quotaInfo": { "resetTime": "2026-12-09T13:55:00Z" }
                },
                "gemini-3.1-flash-image": {
                    "displayName": "Gemini 3.1 Flash Image",
                    "quotaInfo": { "remainingFraction": 1.0, "resetTime": "2026-12-09T18:00:00Z" }
                },
                "tab_flash_lite_preview": {
                    "quotaInfo": { "remainingFraction": 1.0 }
                },
                "claude-opus-5-5-high": {
                    "displayName": "Claude Opus 5.5 (High)",
                    "quotaInfo": { "remainingFraction": 0.88, "resetTime": "2026-12-09T17:00:00Z" }
                }
            }
        }"#;
        let mb = parse_cloudcode_available_models(g4_models_json, now);
        let mg_weekly = mb.iter().find(|b| b.key == "gemini:weekly").expect("gemini:weekly from g4");
        assert_eq!(mg_weekly.remaining_percent, 43);
        let mg_5h = mb.iter().find(|b| b.key == "gemini:5h").expect("gemini:5h proto3 zero from g4");
        assert_eq!(mg_5h.remaining_percent, 0);
        assert_eq!(mg_5h.tone, "critical");
        let mc_5h = mb.iter().find(|b| b.key == "claude:5h").expect("claude:5h");
        assert_eq!(mc_5h.remaining_percent, 88);
    }

    #[test]
    fn gemini_cli_oauth_discovery_from_installed_bundle_shim_and_oauth_client_json() {
        let tmp = tempfile::tempdir().expect("tmp dir");
        let fake_cid_official =
            "681255809395-00000000000000000000000000000000.apps.googleusercontent.com";
        let fake_cid_custom =
            "999999999999-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1.apps.googleusercontent.com";
        // 构造满足格式的长度占位测试串（非真实凭据）
        let fake_sec_bundle = format!("{}{}", "GOCSPX-", "TestBundleSecret1234567890AB");
        let fake_sec_json = format!("{}{}", "GOCSPX-", "TestCustomSecret1234567890CD");

        // 1. 模拟本机 npm 全局安装的 @google/gemini-cli/bundle/gemini.js 与 .cmd shim
        let npm_root = tmp.path().join(".npm-global");
        let bundle_dir = npm_root
            .join("node_modules")
            .join("@google")
            .join("gemini-cli")
            .join("bundle");
        fs::create_dir_all(&bundle_dir).expect("mkdir bundle");
        fs::write(
            bundle_dir.join("gemini.js"),
            format!(
                "const OAUTH_CLIENT_ID = '{fake_cid_official}'; const OAUTH_CLIENT_SECRET = '{fake_sec_bundle}';"
            ),
        )
        .expect("write gemini.js");
        let shim_path = npm_root.join("gemini.cmd");
        fs::write(
            &shim_path,
            "@echo off\r\nnode \"%dp0%\\node_modules\\@google\\gemini-cli\\bundle\\gemini.js\" %*\r\n",
        )
        .expect("write shim");

        let from_bundle = resolve_gemini_cli_oauth_client_candidates(
            Some(shim_path.to_str().unwrap()),
            Some(tmp.path()),
            None,
        )
        .expect("resolve from simulated gemini-cli bundle");
        assert_eq!(from_bundle.len(), 1);
        assert_eq!(from_bundle[0].client_id, fake_cid_official);
        assert_eq!(from_bundle[0].client_secret, fake_sec_bundle);

        // 2. 模拟 ~/.gemini/oauth_client.json（Google Console installed 包装格式）并验证 aud 优先排序
        let gemini_dir = tmp.path().join(".gemini");
        fs::create_dir_all(&gemini_dir).expect("mkdir .gemini");
        fs::write(
            gemini_dir.join("oauth_client.json"),
            json!({
                "installed": {
                    "client_id": fake_cid_custom,
                    "client_secret": fake_sec_json
                }
            })
            .to_string(),
        )
        .expect("write oauth_client.json");

        let mut combined = resolve_gemini_cli_oauth_client_candidates(
            Some(shim_path.to_str().unwrap()),
            Some(tmp.path()),
            None,
        )
        .expect("resolve combined");
        assert_eq!(combined.len(), 2);
        // 未指定 preferred_client_id 时，官方 681255809395- 前缀自动排在首位
        assert_eq!(combined[0].client_id, fake_cid_official);

        // 指定 preferred_client_id 时，精准匹配的客户端应被稳定提升至首位
        prioritize_oauth_candidates_by_client_id(&mut combined, Some(fake_cid_custom));
        assert_eq!(combined[0].client_id, fake_cid_custom);
        assert_eq!(combined[0].client_secret, fake_sec_json);

        // 3. 验证 Gemini CLI 专属授权 URL 使用标准 scope，不含 Antigravity 专属 scope
        let auth_url = build_gemini_cli_oauth_authorize_url(
            fake_cid_official,
            "http://127.0.0.1:45281/callback",
            "state-123",
        )
        .expect("build gemini auth url");
        assert!(auth_url.contains(fake_cid_official));
        assert!(auth_url.contains("cloud-platform"));
        assert!(!auth_url.contains("aicode"));
        assert!(!auth_url.contains("cclog"));
    }

    #[test]
    fn gemini_cli_shim_with_spaces_pnpm_layout_and_discover_consistency() {
        let tmp = tempfile::tempdir().expect("tmp dir");
        let fake_cid = "681255809395-spacepnpmtest000000000000000000.apps.googleusercontent.com";
        let fake_sec = format!("{}{}", "GOCSPX-", "SpacePnpmTestSecret123456789");

        // 1. 含空格目录 + 模拟 pnpm .pnpm 同级 ../gemini-cli-core/dist/src/code_assist/oauth2.js 结构
        let spaced_root = tmp.path().join("My Program Files").join("pnpm global");
        let pnpm_node_modules = spaced_root
            .join("5")
            .join(".pnpm")
            .join("@google+gemini-cli@0.1.0")
            .join("node_modules")
            .join("@google");
        let cli_real_dir = pnpm_node_modules.join("gemini-cli");
        let core_oauth_dir = pnpm_node_modules
            .join("gemini-cli-core")
            .join("dist")
            .join("src")
            .join("code_assist");
        fs::create_dir_all(&cli_real_dir).expect("mkdir cli_real_dir");
        fs::create_dir_all(&core_oauth_dir).expect("mkdir core_oauth_dir");
        fs::write(
            core_oauth_dir.join("oauth2.js"),
            format!(
                "export const OAUTH_CLIENT_ID = '{fake_cid}';\nexport const OAUTH_CLIENT_SECRET = '{fake_sec}';\n"
            ),
        )
        .expect("write oauth2.js");

        // 模拟含双引号空格绝对路径、前序已闭合双引号、以及大小写混合 %DP0%/ 前缀的 Windows shim
        let shim_dir = tmp.path().join("My Shim Bin");
        fs::create_dir_all(&shim_dir).expect("mkdir shim_dir");
        let shim_cmd = shim_dir.join("gemini.cmd");
        let cli_real_str = cli_real_dir.to_string_lossy();
        fs::write(
            &shim_cmd,
            format!(
                "@echo off\r\nset \"NODE_ENV=production\"\r\n\"%DP0%/node.exe\" \"{cli_real_str}\\dist\\index.js\" %*\r\n"
            ),
        )
        .expect("write spaced shim.cmd");

        let resolved = resolve_gemini_cli_oauth_client_candidates(
            Some(shim_cmd.to_str().unwrap()),
            Some(tmp.path()),
            None,
        )
        .expect("resolve from spaced pnpm shim");
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].client_id, fake_cid);
        assert_eq!(resolved[0].client_secret, fake_sec);

        // 2. 验证 discover_local_gemini_cli_oauth_candidates 与 resolve 复用一致结果
        let discovered = discover_local_gemini_cli_oauth_candidates(
            Some(shim_cmd.to_str().unwrap()),
            Some(tmp.path()),
        )
        .expect("discover from spaced pnpm shim");
        assert_eq!(discovered.client_ids, vec![fake_cid.to_string()]);
        assert_eq!(discovered.client_secrets, vec![fake_sec.clone()]);

        // 3. 验证相对 $PSScriptRoot/ 前缀在含空格目录的 .ps1 shim 中也能解析
        let ps_shim_dir = spaced_root.join("5");
        let ps_shim = ps_shim_dir.join("gemini.ps1");
        fs::write(
            &ps_shim,
            "& node \"$PSScriptRoot/.pnpm/@google+gemini-cli@0.1.0/node_modules/@google/gemini-cli/dist/index.js\" $args\n",
        )
        .expect("write gemini.ps1");
        let from_ps1 = resolve_gemini_cli_oauth_client_candidates(
            Some(ps_shim.to_str().unwrap()),
            Some(tmp.path()),
            None,
        )
        .expect("resolve from ps1 shim");
        assert_eq!(from_ps1[0].client_id, fake_cid);
        assert_eq!(from_ps1[0].client_secret, fake_sec);

        // 4. 校验物理脚本路径去重（防止 Windows `\\?\` 前缀导致同一文件被扫描两遍）
        let scan_files = collect_gemini_cli_scan_files(
            Some(shim_cmd.to_str().unwrap()),
            Some(tmp.path()),
        );
        assert_eq!(
            scan_files.len(),
            1,
            "同一 oauth2.js 不应因 canonicalize 前缀差异重复入列: {scan_files:?}"
        );

        // 5. 校验 shim 指向 `@google/gemini-cli-core` 时不会被 `@google/gemini-cli` 前缀截断
        let core_only_root = tmp.path().join("Core Only Shim");
        fs::create_dir_all(&core_only_root).expect("mkdir core_only_root");
        let core_shim = core_only_root.join("gemini-core.cmd");
        let core_pkg_dir = pnpm_node_modules.join("gemini-cli-core");
        fs::write(
            &core_shim,
            format!(
                "@echo off\r\nnode \"{}\\dist\\src\\code_assist\\oauth2.js\" %*\r\n",
                core_pkg_dir.to_string_lossy()
            ),
        )
        .expect("write core_shim");
        let extracted_core = extract_shim_gemini_pkg_dirs(
            &fs::read_to_string(&core_shim).unwrap(),
            &core_only_root,
        );
        assert_eq!(extracted_core.len(), 1);
        assert_eq!(extracted_core[0], core_pkg_dir);
    }
}
