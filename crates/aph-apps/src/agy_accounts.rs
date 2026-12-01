//! Antigravity 2.x/1.x 多账号管理引擎：
//! - 多格式导入解析（纯 RT / email----password----辅邮----2fa----rt / Cockpit Tools JSON）
//! - 零外部依赖 RFC 6238 TOTP 实时 6 位动态码生成（兼容 Base32 与 otpauth:// URI）
//! - 经由 UpstreamConnector::connect_chain 物理网卡直绑 + 独立节点隔离的 Google OAuth 2.0 换码/刷新/用户信息客户端
//! - Windows Credential Manager (UTF-8 JSON) / macOS Keychain / jetski-standalone-oauth-token / CLI / 1.x state.vscdb 原子读写

use aph_core::{
    AccountQuotaBucket, AccountQuotaSnapshot, IsolationSettings, ProxyNode,
};
use aph_net::UpstreamConnector;
#[cfg(target_os = "macos")]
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
pub const GOOGLE_OAUTH_SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile https://www.googleapis.com/auth/cclog https://www.googleapis.com/auth/experimentsandconfigs openid";

/// Windows Credential Manager 单条目 Blob 硬上限为 2560 字节，留 60 字节安全余量
pub const WINDOWS_CRED_MAX_BYTES: usize = 2500;
#[cfg(windows)]
const AGY_KEYRING_TARGET_WIN: &str = "gemini:antigravity";
#[cfg(target_os = "macos")]
const AGY_KEYRING_SERVICE_MAC: &str = "gemini";
#[cfg(any(windows, target_os = "macos"))]
const AGY_KEYRING_USER: &str = "antigravity";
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
    Network(String),
    Protocol(String),
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Revoked(s)
            | Self::InvalidClient(s)
            | Self::ConfigMissing(s)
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

/// 解析 Antigravity 2.x UTF-8 JSON 凭据
pub fn parse_antigravity_credential_payload(raw: &[u8]) -> Result<AntigravityTokenBundle, String> {
    let val: Value = serde_json::from_slice(raw)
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

    Ok(AntigravityTokenBundle {
        access_token,
        token_type,
        refresh_token,
        expiry,
        expiry_timestamp,
        id_token,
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

#[cfg(target_os = "macos")]
fn read_macos_keychain_utf8() -> Result<Option<Vec<u8>>, String> {
    let output = std::process::Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-s",
            AGY_KEYRING_SERVICE_MAC,
            "-a",
            AGY_KEYRING_USER,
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
fn write_macos_keychain_utf8(blob: &[u8]) -> Result<(), String> {
    let encoded = format!("go-keyring-base64:{}", BASE64.encode(blob));
    let output = std::process::Command::new("/usr/bin/security")
        .args([
            "add-generic-password",
            "-U",
            "-s",
            AGY_KEYRING_SERVICE_MAC,
            "-a",
            AGY_KEYRING_USER,
            "-w",
            &encoded,
        ])
        .output()
        .map_err(|e| format!("写入 macOS Keychain 失败: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("写入 macOS Keychain 返回非零状态: {}", stderr.trim()));
    }
    Ok(())
}

/// 读取本机当前 Antigravity 2.x 激活凭据（优先系统凭据库，回退 jetski-standalone-oauth-token）
pub fn read_local_antigravity_credential(
    custom_home_dir: Option<&Path>,
    read_system_keyring: bool,
) -> Result<Option<AntigravityTokenBundle>, String> {
    if read_system_keyring {
        #[cfg(windows)]
        if let Ok(Some(bytes)) = read_windows_credential_utf8(AGY_KEYRING_TARGET_WIN) {
            if let Ok(bundle) = parse_antigravity_credential_payload(&bytes) {
                return Ok(Some(bundle));
            }
        }
        #[cfg(target_os = "macos")]
        if let Ok(Some(bytes)) = read_macos_keychain_utf8() {
            if let Ok(bundle) = parse_antigravity_credential_payload(&bytes) {
                return Ok(Some(bundle));
            }
        }
    }

    let home = custom_home_dir
        .map(Path::to_path_buf)
        .or_else(dirs::home_dir)
        .ok_or_else(|| "无法定位用户主目录".to_string())?;
    let fallback_path = home.join(".gemini").join("jetski-standalone-oauth-token");
    if !fallback_path.is_file() {
        return Ok(None);
    }
    reject_symlink(&fallback_path).map_err(|e| e.to_string())?;
    let bytes = fs::read(&fallback_path)
        .map_err(|e| format!("读取 {} 失败: {e}", fallback_path.display()))?;
    parse_antigravity_credential_payload(&bytes).map(Some)
}

/// 原子写入 Antigravity 2.x 系统凭据 + 回退文件 + 可选 CLI / 1.x state.vscdb 兼容层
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
    let payload = build_antigravity_credential_payload(bundle, max_bytes)?;
    let mut written_targets = Vec::new();

    if write_system_keyring {
        #[cfg(windows)]
        {
            write_windows_credential_utf8(AGY_KEYRING_TARGET_WIN, AGY_KEYRING_USER, &payload)?;
            written_targets.push("Windows Credential Manager (gemini:antigravity)".to_string());
        }
        #[cfg(target_os = "macos")]
        {
            write_macos_keychain_utf8(&payload)?;
            written_targets.push("macOS Keychain (gemini/antigravity)".to_string());
        }
    }

    let home = custom_home_dir
        .map(Path::to_path_buf)
        .or_else(dirs::home_dir)
        .ok_or_else(|| "无法定位用户主目录".to_string())?;
    let gemini_dir = home.join(".gemini");
    let jetski_path = gemini_dir.join("jetski-standalone-oauth-token");
    write_file_atomic_private(&jetski_path, &payload)
        .map_err(|e| format!("写入 {} 失败: {e}", jetski_path.display()))?;
    written_targets.push("~/.gemini/jetski-standalone-oauth-token".to_string());

    let cli_dir = gemini_dir.join("antigravity-cli");
    if cli_dir.is_dir() {
        let cli_token_path = cli_dir.join("antigravity-oauth-token");
        write_file_atomic_private(&cli_token_path, &payload)
            .map_err(|e| format!("写入 {} 失败: {e}", cli_token_path.display()))?;
        written_targets.push("~/.gemini/antigravity-cli/antigravity-oauth-token".to_string());
    }

    // 向下兼容旧版 Antigravity 1.x state.vscdb（仅当真实存在时更新，绝不凭空建空壳）
    if write_system_keyring {
        if let Some(updated_db) = try_sync_legacy_vscdb_if_present(bundle) {
            written_targets.push(updated_db);
        }
    }

    Ok(written_targets)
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

    if let (Some(cid), Some(csec)) = (id, secret) {
        return Ok(vec![OAuthClientConfig {
            client_id: cid,
            client_secret: csec,
            token_endpoint_override: None,
            userinfo_endpoint_override: None,
        }]);
    }

    if let Some(found) = discover_local_antigravity_oauth_candidates(custom_exe_path) {
        let mut pairs = Vec::new();
        for cid in &found.client_ids {
            for csec in &found.client_secrets {
                pairs.push(OAuthClientConfig {
                    client_id: cid.clone(),
                    client_secret: csec.clone(),
                    token_endpoint_override: None,
                    userinfo_endpoint_override: None,
                });
            }
        }
        if !pairs.is_empty() {
            return Ok(pairs);
        }
    }

    Err(OAuthError::ConfigMissing(
        "未在本机检测到已安装的 Antigravity 客户端，请先安装 Antigravity 或在「系统设置 → 高级选项」中填写自定义 OAuth 凭据。".to_string(),
    ))
}

static DISCOVERED_OAUTH_CACHE: once_cell::sync::Lazy<std::sync::Mutex<Option<DiscoveredOAuthCandidates>>> =
    once_cell::sync::Lazy::new(|| std::sync::Mutex::new(None));

/// 仅扫描已安装 Antigravity 本地文件（流式分块读取，不占大内存），免除普通用户手动填写 Client ID/Secret
pub fn discover_local_antigravity_oauth_candidates(
    custom_exe_path: Option<&str>,
) -> Option<DiscoveredOAuthCandidates> {
    if let Ok(guard) = DISCOVERED_OAUTH_CACHE.lock() {
        if let Some(ref cached) = *guard {
            return Some(cached.clone());
        }
    }

    // 1. 优先检查本地显式 JSON 文件（如 ~/.gemini/oauth_client.json）
    if let Some(home) = dirs::home_dir() {
        for path in [
            home.join(".gemini").join("oauth_client.json"),
            home.join(".agent-proxy-hub").join("agy_oauth_client.json"),
        ] {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    let cid = val
                        .get("client_id")
                        .or_else(|| val.get("clientId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let csec = val
                        .get("client_secret")
                        .or_else(|| val.get("clientSecret"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if let (Some(id), Some(sec)) = (cid, csec) {
                        let res = DiscoveredOAuthCandidates {
                            client_ids: vec![id.to_string()],
                            client_secrets: vec![sec.to_string()],
                            source_label: "本地 oauth_client.json".to_string(),
                        };
                        if let Ok(mut g) = DISCOVERED_OAUTH_CACHE.lock() {
                            *g = Some(res.clone());
                        }
                        return Some(res);
                    }
                }
            }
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
    Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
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

    let is_loopback_mock = scheme == "http" && (host == "127.0.0.1" || host == "localhost" || host == "::1");
    if scheme != "https" && !is_loopback_mock {
        return Err(OAuthError::Protocol(
            "安全拦截：OAuth 请求仅允许 HTTPS（本地环回测试除外）".to_string(),
        ));
    }

    let mut req_buf = String::with_capacity(512);
    let host_header = if (scheme == "https" && port == 443) || (scheme == "http" && port == 80) {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    req_buf.push_str(&format!("{method} {path_and_query} HTTP/1.1\r\n"));
    req_buf.push_str(&format!("Host: {host_header}\r\n"));
    req_buf.push_str("User-Agent: AgentProxyHub-OAuth/2.2\r\n");
    req_buf.push_str("Accept: application/json\r\n");
    req_buf.push_str("Accept-Encoding: identity\r\n");
    req_buf.push_str("Connection: close\r\n");
    for (k, v) in extra_headers {
        req_buf.push_str(&format!("{k}: {v}\r\n"));
    }
    let body_bytes = if let Some((ct, payload)) = body {
        req_buf.push_str(&format!("Content-Type: {ct}\r\n"));
        req_buf.push_str(&format!("Content-Length: {}\r\n", payload.len()));
        payload.as_bytes()
    } else {
        &[][..]
    };
    req_buf.push_str("\r\n");

    tokio::time::timeout(Duration::from_secs(15), async {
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
            read_http_response_bounded(&mut tls).await?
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
    .map_err(|_| OAuthError::Network("经独立节点请求 Google OAuth 超时 (15s)".to_string()))?
}

async fn read_http_response_bounded<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<Vec<u8>, OAuthError> {
    let mut out = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|e| OAuthError::Network(format!("读取 OAuth 响应失败: {e}")))?;
        if n == 0 {
            break;
        }
        let remain = MAX_OAUTH_HTTP_BODY.saturating_sub(out.len());
        if remain == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n.min(remain)]);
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
    let (status, body) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        endpoint,
        &[],
        Some(("application/x-www-form-urlencoded", &form)),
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
    let (status, body) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        endpoint,
        &[],
        Some(("application/x-www-form-urlencoded", &form)),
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
    let (status, body) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "GET",
        endpoint,
        &[("Authorization", &auth_header)],
        None,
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

// ==================== 5. Google Cloud Code / Antigravity 实时订阅等级与模型配额查询 ====================

const CLOUDCODE_ENDPOINTS: &[&str] = &[
    "https://daily-cloudcode-pa.sandbox.googleapis.com",
    "https://cloudcode-pa.googleapis.com",
];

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

/// 解析 fetchAvailableModels 响应，按核心模型族汇总最保守剩余配额与重置倒计时
pub fn parse_cloudcode_available_models(body: &str, now_ts: i64) -> Vec<AccountQuotaBucket> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(models_obj) = val.get("models").and_then(Value::as_object) else {
        return Vec::new();
    };

    let mut groups: std::collections::BTreeMap<&'static str, (String, i32, Option<String>, Option<String>)> =
        std::collections::BTreeMap::new();

    for (model_id, meta) in models_obj {
        let Some(qi) = meta.get("quotaInfo").and_then(Value::as_object) else {
            continue;
        };
        let Some(frac) = qi.get("remainingFraction").and_then(Value::as_f64) else {
            continue;
        };
        let pct = (frac.clamp(0.0, 1.0) * 100.0).round() as i32;
        let reset_at = qi
            .get("resetTime")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let reset_hint = reset_at
            .as_deref()
            .and_then(|iso| format_reset_countdown(iso, now_ts));

        let lower = model_id.to_ascii_lowercase();
        let display_lower = meta
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let combined = format!("{lower} {display_lower}");

        let (group_key, default_label) = if combined.contains("claude") {
            ("2_claude", "Claude 4.5")
        } else if combined.contains("gemini") && combined.contains("pro") {
            ("1_gemini_pro", "Gemini Pro")
        } else if combined.contains("gemini") && combined.contains("flash") {
            ("3_gemini_flash", "Gemini Flash")
        } else {
            continue;
        };

        groups
            .entry(group_key)
            .and_modify(|entry| {
                if pct < entry.1 {
                    entry.1 = pct;
                    entry.2 = reset_at.clone();
                    entry.3 = reset_hint.clone();
                }
            })
            .or_insert_with(|| (default_label.to_string(), pct, reset_at, reset_hint));
    }

    groups
        .into_iter()
        .take(3)
        .map(|(k, (label, pct, reset_at, reset_hint))| AccountQuotaBucket {
            key: k.to_string(),
            label,
            remaining_percent: pct,
            reset_at,
            reset_hint,
            tone: tone_for_remaining_percent(pct),
        })
        .collect()
}

/// 经由目标账号专属绑定节点查询 Google Cloud Code 实时订阅等级（ULTRA/PRO/FREE）与分模型剩余配额
pub async fn fetch_antigravity_plan_and_quota(
    connector: &UpstreamConnector,
    relay_node: Option<&ProxyNode>,
    landing_node: &ProxyNode,
    settings: &IsolationSettings,
    access_token: &str,
) -> Option<AccountQuotaSnapshot> {
    if access_token.trim().is_empty() {
        return None;
    }
    let auth_header = format!("Bearer {}", access_token.trim());
    let load_body = json!({
        "metadata": {
            "ideType": "IDE_UNSPECIFIED",
            "platform": "PLATFORM_UNSPECIFIED",
            "pluginType": "GEMINI"
        }
    })
    .to_string();

    let mut plan_tier: Option<String> = None;
    let mut plan_label: Option<String> = None;
    let mut project_id: Option<String> = None;
    let mut active_endpoint: Option<&str> = None;

    for ep in CLOUDCODE_ENDPOINTS {
        let url = format!("{ep}/v1internal:loadCodeAssist");
        if let Ok((status, body)) = http_json_over_node(
            connector,
            relay_node,
            landing_node,
            settings,
            "POST",
            &url,
            &[("Authorization", &auth_header)],
            Some(("application/json", &load_body)),
        )
        .await
        {
            if (200..300).contains(&status) {
                let (t, l, p) = parse_cloudcode_load_assist(&body);
                plan_tier = t;
                plan_label = l;
                project_id = p;
                active_endpoint = Some(ep);
                break;
            }
        }
    }

    let mut buckets = Vec::new();
    let models_ep = active_endpoint.unwrap_or(CLOUDCODE_ENDPOINTS[0]);
    let models_url = format!("{models_ep}/v1internal:fetchAvailableModels");
    let models_body = match project_id.as_deref() {
        Some(pid) => json!({ "project": pid }).to_string(),
        None => "{}".to_string(),
    };
    if let Ok((status, body)) = http_json_over_node(
        connector,
        relay_node,
        landing_node,
        settings,
        "POST",
        &models_url,
        &[("Authorization", &auth_header)],
        Some(("application/json", &models_body)),
    )
    .await
    {
        if (200..300).contains(&status) {
            buckets = parse_cloudcode_available_models(&body, Utc::now().timestamp());
        }
    }

    if plan_tier.is_none() && buckets.is_empty() {
        return None;
    }

    Some(AccountQuotaSnapshot {
        plan_tier,
        plan_label,
        buckets,
        source: "cloudcode_live".to_string(),
        fetched_at: Some(chrono::Local::now().fixed_offset()),
        error: None,
    })
}

/// 从粘贴的完整回调 URL 或裸授权码中提取 (code, state_opt)
pub fn parse_manual_oauth_callback(input: &str) -> Result<(String, Option<String>), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("请输入回调 URL 或授权码".to_string());
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let parsed = Url::parse(trimmed).map_err(|_| "无效的回调 URL 格式".to_string())?;
        let mut code = None;
        let mut state = None;
        let mut err = None;
        for (k, v) in parsed.query_pairs() {
            if k == "code" && !v.trim().is_empty() {
                code = Some(v.into_owned());
            } else if k == "state" && !v.trim().is_empty() {
                state = Some(v.into_owned());
            } else if k == "error" && !v.trim().is_empty() {
                err = Some(v.into_owned());
            }
        }
        if let Some(e) = err {
            return Err(format!("Google 授权被拒绝或取消: {e}"));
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
        };

        // 开启 2500 B 上限时自动省略超大 id_token 瘦身
        let compact = build_antigravity_credential_payload(&bundle, Some(WINDOWS_CRED_MAX_BYTES))
            .expect("compact payload");
        assert!(compact.len() <= WINDOWS_CRED_MAX_BYTES);
        let parsed = parse_antigravity_credential_payload(&compact).expect("parse compact");
        assert_eq!(parsed.refresh_token, bundle.refresh_token);
        assert!(parsed.id_token.is_none());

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
        assert_eq!(buckets[0].label, "Gemini Pro");
        assert_eq!(buckets[0].remaining_percent, 86);
        assert_eq!(buckets[0].tone, "ok");
        assert_eq!(buckets[1].label, "Claude 4.5");
        assert_eq!(buckets[1].remaining_percent, 12);
        assert_eq!(buckets[1].tone, "critical");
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
}
