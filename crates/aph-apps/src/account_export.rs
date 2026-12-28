//! 多平台账号信息导出、脱敏、防公式注入 CSV 与 PBKDF2+AES-256-GCM 加密备份包模块。
//!
//! 覆盖全部 20 款已接入账号池平台（Antigravity + 多应用 OAuth/IDE + 9 款通用 CLI API Key）：
//! - `aph-accounts-bundle-v1` 标准无损 JSON（单平台/跨平台 100% 对称回导）
//! - 单行分隔文本 `TXT`（`----` / `|` 复合列及纯凭据模式，100% 兼容逐行导入器）
//! - 带 `UTF-8 BOM` 与 Excel 公式注入防护的资产盘点 `CSV`
//! - `aph-accounts-encrypted-v1`（PBKDF2-SHA256 100,000 次迭代 + AES-256-GCM）口令加密备份包 `.aphbak`

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use aph_core::{AccountQuotaSnapshot, ManagedAccount, ProjectMetadata, ProxyNode};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::{DateTime, FixedOffset, Local, Utc};
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::Sha256;
use std::collections::{BTreeMap, HashMap, HashSet};
use zeroize::Zeroizing;

use crate::agy_accounts::normalize_totp_secret;
use crate::multi_accounts::{
    normalize_platform_id, platform_display_name, PLATFORM_COPILOT, PLATFORM_CURSOR,
    PLATFORM_TRAE, PLATFORM_WINDSURF, PLATFORM_ZED,
};
use crate::phase4_accounts::is_generic_cli_api_key_platform;

/// 标准无损 JSON 导出格式标识
pub const ACCOUNT_EXPORT_JSON_FORMAT: &str = "aph-accounts-bundle-v1";
/// AES-256-GCM 口令加密导出格式标识
pub const ACCOUNT_EXPORT_ENCRYPTED_FORMAT: &str = "aph-accounts-encrypted-v1";

const DEFAULT_KDF_ITERATIONS: u32 = 100_000;
const MIN_KDF_ITERATIONS: u32 = 100_000;
const MAX_KDF_ITERATIONS: u32 = 1_000_000;

/// 支持的导出格式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountExportFormat {
    Json,
    TxtDelimited,
    TxtTokensOnly,
    Csv,
    EncryptedAphbak,
}

impl AccountExportFormat {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "json" => Some(Self::Json),
            "txt" | "txt_delimited" | "text" => Some(Self::TxtDelimited),
            "txt_tokens" | "txt_tokens_only" | "tokens" => Some(Self::TxtTokensOnly),
            "csv" => Some(Self::Csv),
            "aphbak" | "encrypted" | "encrypted_aphbak" => Some(Self::EncryptedAphbak),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::TxtDelimited => "txt",
            Self::TxtTokensOnly => "txt_tokens",
            Self::Csv => "csv",
            Self::EncryptedAphbak => "aphbak",
        }
    }

    pub fn file_extension(&self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::TxtDelimited | Self::TxtTokensOnly => "txt",
            Self::Csv => "csv",
            Self::EncryptedAphbak => "aphbak",
        }
    }
}

/// 导出凭据敏感度级别
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountExportSecretLevel {
    /// 完整迁移：核心令牌 / API Key + 账号密码 + 辅助邮箱 + 2FA + 平台扩展密钥
    Full,
    /// 仅认证令牌：核心令牌 / API Key + 平台扩展密钥（剥离登录密码、辅邮与 2FA）
    TokensOnly,
    /// 安全脱敏台账：剔除全部令牌、密钥、密码、辅邮与 2FA
    Redacted,
}

impl AccountExportSecretLevel {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "full" | "all" => Some(Self::Full),
            "tokens_only" | "tokens" | "token_only" => Some(Self::TokensOnly),
            "redacted" | "safe" | "none" => Some(Self::Redacted),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::TokensOnly => "tokens_only",
            Self::Redacted => "redacted",
        }
    }
}

/// 导出序列化选项
#[derive(Debug, Clone)]
pub struct AccountExportOptions {
    pub format: AccountExportFormat,
    pub secret_level: AccountExportSecretLevel,
    /// TXT 分隔符（仅允许 "----" 或 "|"，默认 "----"）
    pub delimiter: String,
    /// 对已有 Refresh Token 的平台是否附带短期 Access Token
    pub include_short_lived_access_token: bool,
    /// 安全脱敏台账模式下是否将邮箱打码（如 md***@gmail.com）
    pub mask_emails_in_redacted: bool,
    /// `.aphbak` 加密包口令（至少 4 位）
    pub passphrase: Option<String>,
}

impl Default for AccountExportOptions {
    fn default() -> Self {
        Self {
            format: AccountExportFormat::Json,
            secret_level: AccountExportSecretLevel::Full,
            delimiter: "----".to_string(),
            include_short_lived_access_token: false,
            mask_emails_in_redacted: false,
            passphrase: None,
        }
    }
}

/// 导出渲染产物
#[derive(Debug, Clone)]
pub struct RenderedAccountExport {
    pub format: AccountExportFormat,
    pub secret_level: AccountExportSecretLevel,
    pub count: usize,
    pub content: String,
    pub masked_preview: String,
}

/// 判断该平台是否直接依赖长效 Access Token 鉴权（含密导出时须自动保留 AT）
pub fn platform_requires_access_token(platform: &str) -> bool {
    let norm = normalize_platform_id(platform).unwrap_or(platform);
    matches!(
        norm,
        PLATFORM_CURSOR | PLATFORM_COPILOT | PLATFORM_ZED | PLATFORM_TRAE | PLATFORM_WINDSURF
    )
}

/// 对邮箱执行轻量掩码（例如 `alice.dev@gmail.com` -> `al***@gmail.com`）
pub fn mask_email_for_redacted(email: &str) -> String {
    let t = email.trim();
    if t.is_empty() {
        return String::new();
    }
    if let Some((user, domain)) = t.split_once('@') {
        let chars: Vec<char> = user.chars().collect();
        let prefix: String = if chars.len() <= 2 {
            chars.iter().take(1).collect()
        } else {
            chars.iter().take(2).collect()
        };
        format!("{prefix}***@{domain}")
    } else {
        let chars: Vec<char> = t.chars().collect();
        if chars.len() <= 4 {
            "****".to_string()
        } else {
            let head: String = chars.iter().take(2).collect();
            let tail: String = chars[chars.len() - 2..].iter().collect();
            format!("{head}***{tail}")
        }
    }
}

/// 敏感字符串预览打码（保留少量首尾特征便于核对，绝不暴露可用凭据）
pub fn mask_secret_preview_value(secret: &str) -> String {
    let t = secret.trim();
    if t.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = t.chars().collect();
    if chars.len() <= 8 {
        "••••••••".to_string()
    } else if chars.len() <= 16 {
        let head: String = chars.iter().take(2).collect();
        let tail: String = chars[chars.len() - 2..].iter().collect();
        format!("{head}••••••{tail}")
    } else {
        let head: String = chars.iter().take(5).collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}••••••••{tail}")
    }
}

/// 规范化 TXT 分隔符（仅允许 `----` 或 `|`）
pub fn normalize_txt_delimiter(raw: &str) -> &'static str {
    match raw.trim() {
        "|" => "|",
        _ => "----",
    }
}

/// 标准无损 JSON 导出单条账号结构
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportedAccountRecord {
    pub platform: String,
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub auth_mode: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership_expires_at: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_node_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub expiry_timestamp: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totp_secret: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_meta: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_secrets: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<AccountQuotaSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<FixedOffset>>,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

/// 标准无损 JSON 导出顶层信封
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedAccountsBundle {
    pub format: String,
    pub version: String,
    pub exported_at: DateTime<FixedOffset>,
    pub secret_level: String,
    pub count: usize,
    pub accounts: Vec<ExportedAccountRecord>,
}

/// 口令加密备份包 `.aphbak` 顶层信封
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncryptedAccountsEnvelope {
    pub format: String,
    pub version: String,
    pub created_at: DateTime<FixedOffset>,
    #[serde(default)]
    pub count: usize,
    pub kdf: String,
    pub iterations: u32,
    pub cipher: String,
    pub salt_base64: String,
    pub nonce_base64: String,
    pub tag_base64: String,
    pub ciphertext_base64: String,
}

/// 解析 `aph-accounts-bundle-v1` 跨平台无损备份包后的结构化条目（支持直接按平台分发还原）
#[derive(Debug, Clone)]
pub struct CrossPlatformBundleItem {
    pub line_number: usize,
    pub platform: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub label: Option<String>,
    pub auth_mode: String,
    pub source: Option<String>,
    pub plan_tier: Option<String>,
    pub membership_expires_at: Option<String>,
    pub refresh_token: Option<String>,
    pub access_token: Option<String>,
    pub id_token: Option<String>,
    pub expiry_timestamp: i64,
    pub api_key: Option<String>,
    pub api_base_url: Option<String>,
    pub account_password: Option<String>,
    pub recovery_email: Option<String>,
    pub totp_secret: Option<String>,
    pub provider_meta: BTreeMap<String, String>,
    pub extra_secrets: BTreeMap<String, String>,
    pub quota: Option<AccountQuotaSnapshot>,
    pub valid: bool,
    pub error: Option<String>,
}

fn parse_extra_secrets_map(acct: &ManagedAccount) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(raw) = acct.extra_secrets.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return out;
    };
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) {
        for (k, v) in map {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.insert(k, s.to_string());
            }
        }
    }
    out
}

fn build_exported_record(
    acct: &ManagedAccount,
    node_names: &HashMap<&str, &str>,
    active_ids: &HashSet<String>,
    opts: &AccountExportOptions,
) -> ExportedAccountRecord {
    let norm_platform = normalize_platform_id(&acct.platform)
        .unwrap_or(acct.platform.as_str())
        .to_string();
    let is_redacted = opts.secret_level == AccountExportSecretLevel::Redacted;
    let include_vault_creds = opts.secret_level == AccountExportSecretLevel::Full;
    let is_api_key_mode = acct.auth_mode.eq_ignore_ascii_case("api_key");

    let email = if is_redacted && opts.mask_emails_in_redacted {
        mask_email_for_redacted(&acct.email)
    } else {
        acct.email.clone()
    };
    let display_name = if is_redacted && opts.mask_emails_in_redacted {
        acct.display_name.as_deref().map(mask_email_for_redacted)
    } else {
        acct.display_name.clone()
    };

    let bound_node_name = acct
        .bound_node_id
        .as_deref()
        .and_then(|nid| node_names.get(nid).copied())
        .map(str::to_string);

    let rt_clean = acct
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let at_clean = acct
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let idt_clean = acct
        .id_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let api_key_clean = acct
        .api_key_secret()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (refresh_token, access_token, id_token, expiry_timestamp, api_key, extra_secrets) =
        if is_redacted {
            (None, None, None, 0, None, BTreeMap::new())
        } else {
            // 智能决定是否保留 access_token：
            // 1) Cursor / Copilot / Zed / Trae / Windsurf 直接依赖长效 AT -> 自动保留
            // 2) 非 API Key 账号且无 RT -> 自动保留 AT
            // 3) 用户显式勾选附带短期 AT -> 保留 AT
            let should_keep_at = opts.include_short_lived_access_token
                || platform_requires_access_token(&norm_platform)
                || (!is_api_key_mode && rt_clean.is_none());
            let kept_at = if should_keep_at { at_clean } else { None };
            let mut ex_map = parse_extra_secrets_map(acct);
            // apiKey 已提升到顶层 api_key 字段，extra_secrets 保留平台扩展密钥（如 Kiro / Windsurf）
            ex_map.remove("apiKey");
            ex_map.remove("api_key");
            (
                rt_clean,
                kept_at,
                idt_clean,
                acct.expiry_timestamp,
                api_key_clean,
                ex_map,
            )
        };

    let (password, recovery_email, totp_secret) = if include_vault_creds {
        (
            acct.account_password
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            acct.recovery_email
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            acct.totp_secret
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        )
    } else {
        (None, None, None)
    };

    ExportedAccountRecord {
        platform: norm_platform,
        email,
        display_name,
        label: acct.label.clone(),
        auth_mode: acct.auth_mode.clone(),
        source: acct.source.clone(),
        plan_tier: acct
            .plan_tier
            .clone()
            .or_else(|| acct.quota.as_ref().and_then(|q| q.plan_tier.clone())),
        membership_expires_at: acct.effective_membership_expires_at(),
        status: acct.status.clone(),
        is_active: active_ids.contains(&acct.id),
        bound_node_name,
        refresh_token,
        access_token,
        id_token,
        expiry_timestamp,
        api_key,
        password,
        recovery_email,
        totp_secret,
        provider_meta: acct.provider_meta.clone(),
        extra_secrets,
        quota: acct.quota.clone(),
        created_at: Some(acct.created_at),
    }
}

/// 提取某条账号最核心的单一可导回凭据串（供 TXT 与 CSV 核心凭据列使用）
fn primary_credential_for_record(rec: &ExportedAccountRecord) -> Option<String> {
    if rec.auth_mode.eq_ignore_ascii_case("api_key") {
        if let Some(ref k) = rec.api_key {
            return Some(k.clone());
        }
    }
    if let Some(ref rt) = rec.refresh_token {
        return Some(rt.clone());
    }
    if let Some(ref at) = rec.access_token {
        return Some(at.clone());
    }
    if let Some(ref k) = rec.api_key {
        return Some(k.clone());
    }
    rec.extra_secrets.get("windsurf_api_key").cloned()
}

/// 从配额快照中提取 5h 窗口与 7d/周窗口剩余百分比文本
fn extract_quota_5h_and_7d(quota: Option<&AccountQuotaSnapshot>) -> (String, String) {
    let Some(q) = quota else {
        return (String::new(), String::new());
    };
    let mut five_h: Option<i32> = None;
    let mut weekly: Option<i32> = None;
    for b in &q.buckets {
        let key_l = b.key.to_ascii_lowercase();
        let per_l = b
            .period
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        if per_l == "5h" || key_l.contains("5h") || key_l.contains("five") {
            five_h = Some(match five_h {
                Some(prev) => prev.min(b.remaining_percent),
                None => b.remaining_percent,
            });
        } else if per_l == "weekly"
            || per_l == "7d"
            || key_l.contains("weekly")
            || key_l.contains("7d")
            || key_l.contains("monthly")
        {
            weekly = Some(match weekly {
                Some(prev) => prev.min(b.remaining_percent),
                None => b.remaining_percent,
            });
        }
    }
    // 若平台仅提供单一配额桶（如 Cursor/Copilot/Kiro），回填至 7d/主周期列便于盘点
    if five_h.is_none() && weekly.is_none() {
        if let Some(first) = q.buckets.first() {
            weekly = Some(first.remaining_percent);
        }
    }
    (
        five_h.map(|v| format!("{v}%")).unwrap_or_default(),
        weekly.map(|v| format!("{v}%")).unwrap_or_default(),
    )
}

/// CSV 单元格防公式注入转义 + RFC 4180 引号封装
/// 防止 `=`, `+`, `-`, `@`, `\t`, `\r` 开头内容在 Excel / WPS / LibreOffice 中被当作公式执行
pub fn escape_csv_cell(raw: &str) -> String {
    let trimmed_start = raw.trim_start_matches(' ');
    let needs_formula_guard = raw
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r'))
        || trimmed_start
            .chars()
            .next()
            .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r'));
    let safe = if needs_formula_guard {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    if safe.contains(',') || safe.contains('"') || safe.contains('\n') || safe.contains('\r') {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

fn render_txt_lines(
    records: &[ExportedAccountRecord],
    format: AccountExportFormat,
    secret_level: AccountExportSecretLevel,
    delimiter: &str,
    mask_secrets: bool,
) -> String {
    let mut lines = Vec::with_capacity(records.len());
    for rec in records {
        if secret_level == AccountExportSecretLevel::Redacted {
            let (q5, q7) = extract_quota_5h_and_7d(rec.quota.as_ref());
            let tier = rec.plan_tier.as_deref().unwrap_or("-");
            let quota_str = match (q5.is_empty(), q7.is_empty()) {
                (false, false) => format!("5h:{q5} 7d:{q7}"),
                (false, true) => format!("5h:{q5}"),
                (true, false) => format!("7d:{q7}"),
                (true, true) => "-".to_string(),
            };
            lines.push(format!(
                "{}{delimiter}{}{delimiter}{tier}{delimiter}{}{delimiter}{quota_str}",
                rec.platform, rec.email, rec.status
            ));
            continue;
        }

        let mask_or = |v: &str| -> String {
            if mask_secrets {
                mask_secret_preview_value(v)
            } else {
                v.to_string()
            }
        };

        if format == AccountExportFormat::TxtTokensOnly {
            if rec.platform == PLATFORM_ZED {
                if let (Some(uid), Some(at)) = (
                    rec.provider_meta.get("zed_user_id"),
                    rec.access_token.as_deref(),
                ) {
                    lines.push(format!("{uid}{delimiter}{}", mask_or(at)));
                    continue;
                }
            }
            if let Some(cred) = primary_credential_for_record(rec) {
                lines.push(mask_or(&cred));
            }
            continue;
        }

        // TxtDelimited 复合列模式
        if rec.platform == PLATFORM_ZED {
            if let (Some(uid), Some(at)) = (
                rec.provider_meta.get("zed_user_id"),
                rec.access_token.as_deref(),
            ) {
                let mut cols = vec![uid.clone(), mask_or(at)];
                if let Some(ref lbl) = rec.label.as_deref().filter(|s| !s.trim().is_empty()) {
                    cols.push((*lbl).to_string());
                }
                lines.push(cols.join(delimiter));
                continue;
            }
        }

        if rec.auth_mode.eq_ignore_ascii_case("api_key")
            || is_generic_cli_api_key_platform(&rec.platform)
        {
            if let Some(ref key) = rec.api_key {
                let mut cols = Vec::new();
                let name = rec
                    .label
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(rec.email.as_str());
                if !name.trim().is_empty() {
                    cols.push(name.trim().to_string());
                }
                if let Some(base) = rec
                    .provider_meta
                    .get("api_base_url")
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    cols.push(base.trim().to_string());
                }
                cols.push(mask_or(key));
                lines.push(cols.join(delimiter));
                continue;
            }
        }

        // 标准 OAuth / Token 账号复合列：email----password----recovery_email----totp_secret----token
        let mut cols = Vec::new();
        if !rec.email.trim().is_empty() {
            cols.push(rec.email.trim().to_string());
        }
        if secret_level == AccountExportSecretLevel::Full {
            if let Some(ref pwd) = rec.password {
                cols.push(if mask_secrets {
                    "••••••••".to_string()
                } else {
                    pwd.clone()
                });
            }
            if let Some(ref remail) = rec.recovery_email {
                cols.push(if mask_secrets {
                    mask_email_for_redacted(remail)
                } else {
                    remail.clone()
                });
            }
            if let Some(ref totp) = rec.totp_secret {
                cols.push(mask_or(totp));
            }
        }
        if let Some(cred) = primary_credential_for_record(rec) {
            cols.push(mask_or(&cred));
        }
        if !cols.is_empty() {
            lines.push(cols.join(delimiter));
        }
    }
    lines.join("\n")
}

fn render_csv_content(
    records: &[ExportedAccountRecord],
    secret_level: AccountExportSecretLevel,
    mask_secrets: bool,
) -> String {
    let mut out = String::new();
    // 写入 UTF-8 BOM，保证 Windows Excel 双击直开中文无乱码
    if !mask_secrets {
        out.push('\u{FEFF}');
    }

    let headers: &[&str] = match secret_level {
        AccountExportSecretLevel::Full => &[
            "平台",
            "账号/邮箱",
            "备注",
            "认证方式",
            "订阅等级",
            "会员到期",
            "状态",
            "5h余量%",
            "7d余量%",
            "绑定出口节点",
            "密码",
            "辅助邮箱",
            "2FA密钥",
            "核心凭据",
            "创建时间",
        ],
        AccountExportSecretLevel::TokensOnly => &[
            "平台",
            "账号/邮箱",
            "备注",
            "认证方式",
            "订阅等级",
            "会员到期",
            "状态",
            "5h余量%",
            "7d余量%",
            "绑定出口节点",
            "核心凭据",
            "创建时间",
        ],
        AccountExportSecretLevel::Redacted => &[
            "平台",
            "账号/邮箱",
            "备注",
            "认证方式",
            "订阅等级",
            "会员到期",
            "状态",
            "5h余量%",
            "7d余量%",
            "绑定出口节点",
            "创建时间",
        ],
    };
    out.push_str(
        &headers
            .iter()
            .map(|h| escape_csv_cell(h))
            .collect::<Vec<_>>()
            .join(","),
    );
    out.push_str("\r\n");

    for rec in records {
        let (q5, q7) = extract_quota_5h_and_7d(rec.quota.as_ref());
        let created = rec
            .created_at
            .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
            .unwrap_or_default();
        let status_label = if rec.is_active {
            format!("{} (使用中)", rec.status)
        } else {
            rec.status.clone()
        };
        let mut row = vec![
            platform_display_name(&rec.platform).to_string(),
            rec.email.clone(),
            rec.label.clone().unwrap_or_default(),
            rec.auth_mode.clone(),
            rec.plan_tier.clone().unwrap_or_default(),
            rec.membership_expires_at.clone().unwrap_or_default(),
            status_label,
            q5,
            q7,
            rec.bound_node_name.clone().unwrap_or_default(),
        ];

        let primary_cred = primary_credential_for_record(rec)
            .map(|c| {
                if mask_secrets {
                    mask_secret_preview_value(&c)
                } else {
                    c
                }
            })
            .unwrap_or_default();

        match secret_level {
            AccountExportSecretLevel::Full => {
                row.push(
                    rec.password
                        .as_deref()
                        .map(|p| {
                            if mask_secrets {
                                "••••••••".to_string()
                            } else {
                                p.to_string()
                            }
                        })
                        .unwrap_or_default(),
                );
                row.push(
                    rec.recovery_email
                        .as_deref()
                        .map(|r| {
                            if mask_secrets {
                                mask_email_for_redacted(r)
                            } else {
                                r.to_string()
                            }
                        })
                        .unwrap_or_default(),
                );
                row.push(
                    rec.totp_secret
                        .as_deref()
                        .map(|t| {
                            if mask_secrets {
                                mask_secret_preview_value(t)
                            } else {
                                t.to_string()
                            }
                        })
                        .unwrap_or_default(),
                );
                row.push(primary_cred);
            }
            AccountExportSecretLevel::TokensOnly => {
                row.push(primary_cred);
            }
            AccountExportSecretLevel::Redacted => {}
        }
        row.push(created);

        out.push_str(
            &row.iter()
                .map(|cell| escape_csv_cell(cell))
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push_str("\r\n");
    }

    out
}

fn mask_record_for_json_preview(rec: &ExportedAccountRecord) -> ExportedAccountRecord {
    let mut masked = rec.clone();
    masked.refresh_token = rec.refresh_token.as_deref().map(mask_secret_preview_value);
    masked.access_token = rec.access_token.as_deref().map(mask_secret_preview_value);
    masked.id_token = rec.id_token.as_deref().map(mask_secret_preview_value);
    masked.api_key = rec.api_key.as_deref().map(mask_secret_preview_value);
    masked.password = rec.password.as_deref().map(|_| "••••••••".to_string());
    masked.recovery_email = rec.recovery_email.as_deref().map(mask_email_for_redacted);
    masked.totp_secret = rec.totp_secret.as_deref().map(mask_secret_preview_value);
    masked.extra_secrets = rec
        .extra_secrets
        .iter()
        .map(|(k, v)| (k.clone(), mask_secret_preview_value(v)))
        .collect();
    masked
}

fn truncate_preview_text(raw: &str, max_lines: usize) -> String {
    let mut lines = raw.lines();
    let mut kept = Vec::new();
    for _ in 0..max_lines {
        if let Some(l) = lines.next() {
            kept.push(l);
        } else {
            return kept.join("\n");
        }
    }
    let remaining = lines.count();
    if remaining > 0 {
        kept.push("...（预览已截断，完整内容请通过「复制导出内容」或「保存至下载目录」获取）");
    }
    kept.join("\n")
}

/// 使用 PBKDF2-SHA256 (100,000 次迭代) + AES-256-GCM 加密账号备份 JSON 为 `.aphbak` 信封
pub fn encrypt_accounts_aphbak(
    plaintext_json: &str,
    passphrase: &str,
    account_count: usize,
) -> Result<String, String> {
    if passphrase.trim().is_empty() || passphrase.chars().count() < 4 {
        return Err("加密备份口令长度至少 4 位，请设置口令后再导出 .aphbak 加密包。".to_string());
    }

    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut salt);
    rand::thread_rng().fill_bytes(&mut nonce_bytes);

    let mut key = Zeroizing::new([0u8; 32]);
    pbkdf2_hmac::<Sha256>(
        passphrase.as_bytes(),
        &salt,
        DEFAULT_KDF_ITERATIONS,
        &mut *key,
    );

    let cipher = Aes256Gcm::new_from_slice(&*key)
        .map_err(|e| format!("初始化 AES-256-GCM 加密器失败: {e}"))?;
    let ct_with_tag = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext_json.as_bytes())
        .map_err(|e| format!("加密账号备份失败: {e}"))?;
    let ct_len = ct_with_tag.len() - 16;
    let (ciphertext, tag) = ct_with_tag.split_at(ct_len);

    let envelope = EncryptedAccountsEnvelope {
        format: ACCOUNT_EXPORT_ENCRYPTED_FORMAT.to_string(),
        version: ProjectMetadata::VERSION.to_string(),
        created_at: Utc::now().fixed_offset(),
        count: account_count,
        kdf: "PBKDF2-SHA256".to_string(),
        iterations: DEFAULT_KDF_ITERATIONS,
        cipher: "AES-256-GCM".to_string(),
        salt_base64: BASE64.encode(salt),
        nonce_base64: BASE64.encode(nonce_bytes),
        tag_base64: BASE64.encode(tag),
        ciphertext_base64: BASE64.encode(ciphertext),
    };

    serde_json::to_string_pretty(&envelope).map_err(|e| format!("序列化加密信封失败: {e}"))
}

/// 快速判断输入文本是否为 `aph-accounts-encrypted-v1` 口令加密备份包
pub fn is_encrypted_accounts_aphbak(raw: &str) -> bool {
    let trimmed = raw.trim().trim_start_matches('\u{FEFF}');
    if !trimmed.starts_with('{') || !trimmed.contains(ACCOUNT_EXPORT_ENCRYPTED_FORMAT) {
        return false;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|v| {
            v.get("format")
                .and_then(Value::as_str)
                .map(|f| f == ACCOUNT_EXPORT_ENCRYPTED_FORMAT)
        })
        .unwrap_or(false)
}

/// 解密 `aph-accounts-encrypted-v1` 口令加密备份包，返回原始明文 JSON
pub fn decrypt_accounts_aphbak(raw_envelope: &str, passphrase: &str) -> Result<String, String> {
    if passphrase.trim().is_empty() {
        return Err("检测到 .aphbak 口令加密备份包，请输入解密口令。".to_string());
    }
    let trimmed = raw_envelope.trim().trim_start_matches('\u{FEFF}');
    let envelope: EncryptedAccountsEnvelope = serde_json::from_str(trimmed)
        .map_err(|_| "无效的 .aphbak 加密备份信封格式。".to_string())?;
    if envelope.format != ACCOUNT_EXPORT_ENCRYPTED_FORMAT {
        return Err(format!("不支持的加密备份版本: {}", envelope.format));
    }
    if envelope.iterations < MIN_KDF_ITERATIONS || envelope.iterations > MAX_KDF_ITERATIONS {
        return Err(format!(
            "非法或不受信任的 KDF 迭代次数: {}（允许范围 {}~{}）",
            envelope.iterations, MIN_KDF_ITERATIONS, MAX_KDF_ITERATIONS
        ));
    }

    let salt = BASE64
        .decode(&envelope.salt_base64)
        .map_err(|_| "加密信封 Salt 解码失败。".to_string())?;
    let nonce_bytes = BASE64
        .decode(&envelope.nonce_base64)
        .map_err(|_| "加密信封 Nonce 解码失败。".to_string())?;
    let tag = BASE64
        .decode(&envelope.tag_base64)
        .map_err(|_| "加密信封 Tag 解码失败。".to_string())?;
    let ciphertext = BASE64
        .decode(&envelope.ciphertext_base64)
        .map_err(|_| "加密信封密文解码失败。".to_string())?;

    if salt.len() < 16 || nonce_bytes.len() != 12 || tag.len() != 16 {
        return Err("加密信封参数长度非法。".to_string());
    }

    let mut key = Zeroizing::new([0u8; 32]);
    pbkdf2_hmac::<Sha256>(
        passphrase.as_bytes(),
        &salt,
        envelope.iterations,
        &mut *key,
    );

    let mut ct_with_tag = Vec::with_capacity(ciphertext.len() + tag.len());
    ct_with_tag.extend_from_slice(&ciphertext);
    ct_with_tag.extend_from_slice(&tag);

    let cipher = Aes256Gcm::new_from_slice(&*key)
        .map_err(|e| format!("初始化 AES-256-GCM 解密器失败: {e}"))?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce_bytes), ct_with_tag.as_slice())
        .map_err(|_| "解密失败：口令不正确或加密备份内容已损坏。".to_string())?;

    String::from_utf8(plaintext).map_err(|_| "解密后的账号数据不是合法的 UTF-8 JSON。".to_string())
}

/// 判断文本是否为标准 `aph-accounts-bundle-v1` 导出包
pub fn is_aph_accounts_bundle(raw: &str) -> bool {
    let trimmed = raw.trim().trim_start_matches('\u{FEFF}');
    if !trimmed.starts_with('{') || !trimmed.contains(ACCOUNT_EXPORT_JSON_FORMAT) {
        return false;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|v| {
            v.get("format")
                .and_then(Value::as_str)
                .map(|f| f == ACCOUNT_EXPORT_JSON_FORMAT)
        })
        .unwrap_or(false)
}

/// 解析 `aph-accounts-bundle-v1` 标准导出包为跨平台结构化导入条目（100% 字段保真）
pub fn parse_aph_accounts_bundle(
    raw: &str,
    fallback_platform: &str,
) -> Option<Vec<CrossPlatformBundleItem>> {
    let trimmed = raw.trim().trim_start_matches('\u{FEFF}');
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    if val.get("format").and_then(Value::as_str) != Some(ACCOUNT_EXPORT_JSON_FORMAT) {
        return None;
    }
    let arr = val.get("accounts").and_then(Value::as_array)?;
    let fallback_norm = normalize_platform_id(fallback_platform).unwrap_or("antigravity");

    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let get_s = |keys: &[&str]| -> Option<String> {
            for k in keys {
                if let Some(s) = obj
                    .get(*k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(s.to_string());
                }
            }
            None
        };

        let raw_plat = get_s(&["platform"]).unwrap_or_else(|| fallback_norm.to_string());
        let resolved_plat = normalize_platform_id(&raw_plat);
        let platform_str = resolved_plat.unwrap_or(fallback_norm).to_string();

        let email = get_s(&["email"]);
        let display_name = get_s(&["display_name", "displayName"]);
        let label = get_s(&["label", "name", "remark"]);
        let source = get_s(&["source"]);
        let plan_tier = get_s(&["plan_tier", "planTier"]);
        let membership_expires_at = get_s(&[
            "membership_expires_at",
            "membershipExpiresAt",
            "subscription_expires_at",
            "subscriptionExpiresAt",
        ])
        .and_then(|s| aph_core::normalize_membership_expires_at(&s).ok());
        let refresh_token = get_s(&["refresh_token", "refreshToken"]);
        let access_token = get_s(&["access_token", "accessToken"]);
        let id_token = get_s(&["id_token", "idToken"]);
        let expiry_timestamp = obj
            .get("expiry_timestamp")
            .or_else(|| obj.get("expiryTimestamp"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let mut api_key = get_s(&["api_key", "apiKey"]);
        let password = obj
            .get("password")
            .or_else(|| obj.get("account_password"))
            .or_else(|| obj.get("accountPassword"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let recovery_email = get_s(&["recovery_email", "recoveryEmail"]);
        let totp_secret = get_s(&["totp_secret", "totpSecret", "two_factor_secret"])
            .and_then(|s| normalize_totp_secret(&s).ok().or(Some(s)));

        let mut provider_meta = BTreeMap::new();
        if let Some(pm) = obj
            .get("provider_meta")
            .or_else(|| obj.get("providerMeta"))
            .and_then(Value::as_object)
        {
            for (k, v) in pm {
                if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    provider_meta.insert(k.clone(), s.to_string());
                }
            }
        }
        let api_base_url = get_s(&["api_base_url", "apiBaseUrl"])
            .or_else(|| provider_meta.get("api_base_url").cloned());

        let mut extra_secrets = BTreeMap::new();
        if let Some(es) = obj
            .get("extra_secrets")
            .or_else(|| obj.get("extraSecrets"))
            .and_then(Value::as_object)
        {
            for (k, v) in es {
                if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    if (k == "apiKey" || k == "api_key") && api_key.is_none() {
                        api_key = Some(s.to_string());
                    } else {
                        extra_secrets.insert(k.clone(), s.to_string());
                    }
                }
            }
        }
        let quota = obj
            .get("quota")
            .and_then(|v| serde_json::from_value::<AccountQuotaSnapshot>(v.clone()).ok());

        let explicit_mode = get_s(&["auth_mode", "authMode"]);
        let auth_mode = explicit_mode.unwrap_or_else(|| {
            if refresh_token.is_none() && access_token.is_none() && api_key.is_some() {
                "api_key".to_string()
            } else {
                "oauth".to_string()
            }
        });

        let has_cred = refresh_token.is_some()
            || access_token.is_some()
            || api_key.is_some()
            || extra_secrets.contains_key("windsurf_api_key");
        let (valid, error) = if resolved_plat.is_none() {
            (
                false,
                Some(format!("不支持的目标平台标识: {raw_plat}")),
            )
        } else if !has_cred {
            (
                false,
                Some("该条目为脱敏台账记录，缺少有效令牌或 API Key，无法导入凭据".to_string()),
            )
        } else {
            (true, None)
        };

        out.push(CrossPlatformBundleItem {
            line_number: idx + 1,
            platform: platform_str,
            email,
            display_name,
            label,
            auth_mode,
            source,
            plan_tier,
            membership_expires_at,
            refresh_token,
            access_token,
            id_token,
            expiry_timestamp,
            api_key,
            api_base_url,
            account_password: password,
            recovery_email,
            totp_secret,
            provider_meta,
            extra_secrets,
            quota,
            valid,
            error,
        });
    }
    Some(out)
}

/// 解析外部多平台导出包（例如 Sub2API 风格的 `{ "exported_at": ..., "accounts": [{ "platform": "openai", "credentials": { ... }, "extra": { ... } }] }`）。
/// 严格要求：非 `aph-accounts-bundle-v1`、顶层存在非空 `accounts` 数组，且数组内至少有一条对象包含对象型 `credentials` 字段，避免误伤旧版单平台 JSON。
pub fn parse_external_accounts_bundle(
    raw: &str,
    fallback_platform: &str,
) -> Option<Vec<CrossPlatformBundleItem>> {
    let trimmed = raw.trim().trim_start_matches('\u{FEFF}').trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    if val.get("format").and_then(Value::as_str) == Some(ACCOUNT_EXPORT_JSON_FORMAT) {
        return None;
    }
    let arr = val.get("accounts").and_then(Value::as_array)?;
    if arr.is_empty() {
        return None;
    }
    let has_credentials_obj = arr
        .iter()
        .any(|item| item.get("credentials").is_some_and(Value::is_object));
    if !has_credentials_obj {
        return None;
    }

    let fallback_norm = normalize_platform_id(fallback_platform).unwrap_or("antigravity");
    let mut out = Vec::with_capacity(arr.len());

    for (idx, item) in arr.iter().enumerate() {
        let line_number = idx + 1;
        let Some(obj) = item.as_object() else {
            out.push(CrossPlatformBundleItem {
                line_number,
                platform: fallback_norm.to_string(),
                email: None,
                display_name: None,
                label: None,
                auth_mode: "oauth".to_string(),
                source: None,
                plan_tier: None,
                membership_expires_at: None,
                refresh_token: None,
                access_token: None,
                id_token: None,
                expiry_timestamp: 0,
                api_key: None,
                api_base_url: None,
                account_password: None,
                recovery_email: None,
                totp_secret: None,
                provider_meta: BTreeMap::new(),
                extra_secrets: BTreeMap::new(),
                quota: None,
                valid: false,
                error: Some("账号条目不是合法 JSON 对象".to_string()),
            });
            continue;
        };

        let raw_plat = obj
            .get("platform")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resolved_plat = match raw_plat {
            Some(rp) => match normalize_platform_id(rp) {
                Some(norm) => norm,
                None => {
                    let hint_email = obj
                        .get("credentials")
                        .and_then(|c| c.get("email"))
                        .or_else(|| obj.get("extra").and_then(|e| e.get("email")))
                        .or_else(|| obj.get("email"))
                        .or_else(|| obj.get("name"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    out.push(CrossPlatformBundleItem {
                        line_number,
                        platform: rp.to_string(),
                        email: hint_email,
                        display_name: None,
                        label: None,
                        auth_mode: "oauth".to_string(),
                        source: None,
                        plan_tier: None,
                        membership_expires_at: None,
                        refresh_token: None,
                        access_token: None,
                        id_token: None,
                        expiry_timestamp: 0,
                        api_key: None,
                        api_base_url: None,
                        account_password: None,
                        recovery_email: None,
                        totp_secret: None,
                        provider_meta: BTreeMap::new(),
                        extra_secrets: BTreeMap::new(),
                        quota: None,
                        valid: false,
                        error: Some(format!("不支持的目标平台标识: {rp}")),
                    });
                    continue;
                }
            },
            None => fallback_norm,
        };

        let parsed = crate::multi_accounts::parse_platform_json_item_inner(
            resolved_plat,
            line_number,
            item,
            false,
        );
        let ext_membership_expires = obj
            .get("membership_expires_at")
            .or_else(|| obj.get("membershipExpiresAt"))
            .or_else(|| obj.get("subscription_expires_at"))
            .or_else(|| obj.get("extra").and_then(|e| e.get("membership_expires_at")))
            .and_then(Value::as_str)
            .and_then(|s| aph_core::normalize_membership_expires_at(s).ok());
        out.push(CrossPlatformBundleItem {
            line_number: parsed.line_number,
            platform: resolved_plat.to_string(),
            email: parsed.email,
            display_name: parsed.display_name,
            label: parsed.label,
            auth_mode: parsed.auth_mode,
            source: None,
            plan_tier: parsed.plan_tier,
            membership_expires_at: ext_membership_expires,
            refresh_token: parsed.refresh_token,
            access_token: parsed.access_token,
            id_token: parsed.id_token,
            expiry_timestamp: parsed.expiry_timestamp,
            api_key: parsed.api_key,
            api_base_url: parsed.api_base_url,
            account_password: parsed.account_password,
            recovery_email: parsed.recovery_email,
            totp_secret: parsed.totp_secret,
            provider_meta: parsed.provider_meta,
            extra_secrets: parsed.extra_secrets,
            quota: None,
            valid: parsed.valid,
            error: parsed.error,
        });
    }

    Some(out)
}

/// 将指定账号列表按选定格式与敏感度导出（同时返回防窥遮罩预览）
pub fn export_accounts_bundle(
    accounts: &[ManagedAccount],
    nodes: &[ProxyNode],
    active_ids: &HashSet<String>,
    opts: &AccountExportOptions,
) -> Result<RenderedAccountExport, String> {
    if accounts.is_empty() {
        return Err("当前范围内没有可导出的账号记录。".to_string());
    }

    let node_names: HashMap<&str, &str> = nodes
        .iter()
        .map(|n| (n.id.as_str(), n.name.as_str()))
        .collect();
    let records: Vec<ExportedAccountRecord> = accounts
        .iter()
        .map(|a| build_exported_record(a, &node_names, active_ids, opts))
        .collect();
    let count = records.len();
    let delim = normalize_txt_delimiter(&opts.delimiter);

    let (content, masked_preview) = match opts.format {
        AccountExportFormat::Json => {
            let bundle = ExportedAccountsBundle {
                format: ACCOUNT_EXPORT_JSON_FORMAT.to_string(),
                version: ProjectMetadata::VERSION.to_string(),
                exported_at: Local::now().fixed_offset(),
                secret_level: opts.secret_level.as_str().to_string(),
                count,
                accounts: records.clone(),
            };
            let full_json = serde_json::to_string_pretty(&bundle)
                .map_err(|e| format!("序列化导出 JSON 失败: {e}"))?;
            let preview_json = if opts.secret_level == AccountExportSecretLevel::Redacted {
                full_json.clone()
            } else {
                let masked_bundle = ExportedAccountsBundle {
                    accounts: records.iter().map(mask_record_for_json_preview).collect(),
                    ..bundle
                };
                serde_json::to_string_pretty(&masked_bundle).unwrap_or_default()
            };
            (full_json, truncate_preview_text(&preview_json, 240))
        }
        AccountExportFormat::TxtDelimited | AccountExportFormat::TxtTokensOnly => {
            let full_txt = render_txt_lines(&records, opts.format, opts.secret_level, delim, false);
            let masked_txt = if opts.secret_level == AccountExportSecretLevel::Redacted {
                full_txt.clone()
            } else {
                render_txt_lines(&records, opts.format, opts.secret_level, delim, true)
            };
            (full_txt, truncate_preview_text(&masked_txt, 240))
        }
        AccountExportFormat::Csv => {
            let full_csv = render_csv_content(&records, opts.secret_level, false);
            let masked_csv = if opts.secret_level == AccountExportSecretLevel::Redacted {
                full_csv.trim_start_matches('\u{FEFF}').to_string()
            } else {
                render_csv_content(&records, opts.secret_level, true)
            };
            (full_csv, truncate_preview_text(&masked_csv, 240))
        }
        AccountExportFormat::EncryptedAphbak => {
            let pass = opts.passphrase.as_deref().unwrap_or("");
            let bundle = ExportedAccountsBundle {
                format: ACCOUNT_EXPORT_JSON_FORMAT.to_string(),
                version: ProjectMetadata::VERSION.to_string(),
                exported_at: Local::now().fixed_offset(),
                secret_level: opts.secret_level.as_str().to_string(),
                count,
                accounts: records,
            };
            let plain_json = serde_json::to_string_pretty(&bundle)
                .map_err(|e| format!("序列化待加密账号包失败: {e}"))?;
            let encrypted = encrypt_accounts_aphbak(&plain_json, pass, count)?;
            // 加密包本身即为安全密文，预览展示完整头部与摘要密文即可
            let preview = truncate_preview_text(&encrypted, 40);
            (encrypted, preview)
        }
    };

    Ok(RenderedAccountExport {
        format: opts.format,
        secret_level: opts.secret_level,
        count,
        content,
        masked_preview,
    })
}

/// 生成受控安全的导出文件名（仅白名单字符 + 时间戳 + 白名单扩展名）
pub fn build_safe_export_filename(scope_slug: &str, format: AccountExportFormat) -> String {
    let clean_slug: String = scope_slug
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let slug = clean_slug.trim_matches('-');
    let slug = if slug.is_empty() { "bundle" } else { slug };
    let ts = Local::now().format("%Y%m%d-%H%M%S");
    format!(
        "aph-accounts-{slug}-{ts}.{}",
        format.file_extension()
    )
}

/// 校验文件名是否为本服务生成的受控导出文件名（防目录穿越与任意路径打开）
pub fn is_safe_export_filename(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || !trimmed.starts_with("aph-accounts-")
    {
        return false;
    }
    let valid_chars = trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid_chars {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.ends_with(".json")
        || lower.ends_with(".txt")
        || lower.ends_with(".csv")
        || lower.ends_with(".aphbak")
}

/// 合并额外敏感 JSON 字段（辅助函数）
pub fn extra_secrets_map_to_json(map: &BTreeMap<String, String>) -> Option<String> {
    if map.is_empty() {
        return None;
    }
    let mut obj = Map::new();
    for (k, v) in map {
        if !v.trim().is_empty() {
            obj.insert(k.clone(), Value::String(v.clone()));
        }
    }
    if obj.is_empty() {
        None
    } else {
        serde_json::to_string(&obj).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aph_core::AccountQuotaBucket;

    fn sample_accounts() -> Vec<ManagedAccount> {
        let mut agy = ManagedAccount {
            id: "acct_agy1".to_string(),
            platform: "antigravity".to_string(),
            email: "alice.pro@gmail.com".to_string(),
            display_name: Some("Alice".to_string()),
            label: Some("主力号".to_string()),
            source: "oauth".to_string(),
            auth_mode: "oauth".to_string(),
            plan_tier: Some("ULTRA".to_string()),
            membership_expires_at: Some("2027-01-24".to_string()),
            refresh_token: Some("1//0g_SAMPLE_AGY_REFRESH_TOKEN_123456".to_string()),
            access_token: Some("ya29.SHORT_LIVED_ACCESS_TOKEN".to_string()),
            id_token: Some("eyJ.agy.idtoken".to_string()),
            expiry_timestamp: 1_900_000_000,
            account_password: Some("SuperSecret#2026".to_string()),
            recovery_email: Some("backup@outlook.com".to_string()),
            totp_secret: Some("JBSWY3DPEHPK3PXP".to_string()),
            bound_node_id: Some("node_jp".to_string()),
            status: "valid".to_string(),
            quota: Some(AccountQuotaSnapshot {
                plan_tier: Some("ULTRA".to_string()),
                plan_label: Some("Google AI Ultra".to_string()),
                subscription_expires_at: None,
                buckets: vec![
                    AccountQuotaBucket {
                        key: "gemini:5h".to_string(),
                        label: "Gemini 5h".to_string(),
                        period: Some("5h".to_string()),
                        remaining_percent: 88,
                        ..Default::default()
                    },
                    AccountQuotaBucket {
                        key: "gemini:weekly".to_string(),
                        label: "Gemini 7d".to_string(),
                        period: Some("weekly".to_string()),
                        remaining_percent: 64,
                        ..Default::default()
                    },
                ],
                source: "cloudcode".to_string(),
                fetched_at: None,
                error: None,
            }),
            ..ManagedAccount::default()
        };
        agy.provider_meta
            .insert("region_edition".to_string(), "intl".to_string());

        let mut cursor = ManagedAccount {
            id: "acct_cur1".to_string(),
            platform: "cursor".to_string(),
            email: "=CMD|' /C calc'!A0@evil.com".to_string(),
            label: Some("+SUM(1,2) 备注".to_string()),
            source: "local".to_string(),
            auth_mode: "oauth".to_string(),
            plan_tier: Some("PRO".to_string()),
            refresh_token: None,
            access_token: Some("eyJhbGciOiJIUzI1NiJ9.cursor_long_token.sig".to_string()),
            status: "valid".to_string(),
            ..ManagedAccount::default()
        };
        cursor
            .provider_meta
            .insert("auth_id".to_string(), "auth0|cur_123".to_string());

        let mut kiro = ManagedAccount {
            id: "acct_kiro1".to_string(),
            platform: "kiro".to_string(),
            email: "builder@aws.dev".to_string(),
            source: "device_code".to_string(),
            auth_mode: "device_code".to_string(),
            refresh_token: Some("aor_kiro_rt_secret_999".to_string()),
            access_token: Some("aoa_kiro_at_short".to_string()),
            status: "valid".to_string(),
            ..ManagedAccount::default()
        };
        kiro.provider_meta
            .insert("idc_region".to_string(), "us-east-1".to_string());
        kiro.set_extra_secret_field("kiro_client_id", Some("cid_kiro_001".to_string()));
        kiro.set_extra_secret_field("kiro_client_secret", Some("csec_kiro_999".to_string()));

        let mut deepseek = ManagedAccount {
            id: "acct_ds1".to_string(),
            platform: crate::phase4_accounts::PLATFORM_DEEPSEEK_HARNESS.to_string(),
            email: "DeepSeek 中转".to_string(),
            label: Some("DeepSeek 中转".to_string()),
            source: "api_key".to_string(),
            auth_mode: "api_key".to_string(),
            plan_tier: Some("API KEY".to_string()),
            status: "valid".to_string(),
            ..ManagedAccount::default()
        };
        deepseek.set_api_key_secret(Some("sk-deepseek-live-secret-8888".to_string()));
        deepseek.provider_meta.insert(
            "api_base_url".to_string(),
            "https://api.deepseek.com/v1".to_string(),
        );

        vec![agy, cursor, kiro, deepseek]
    }

    #[test]
    fn json_export_preserves_cursor_at_omits_agy_short_at_and_roundtrips() {
        let accounts = sample_accounts();
        let nodes = vec![ProxyNode {
            id: "node_jp".to_string(),
            name: "日本家宽".to_string(),
            ..ProxyNode::default()
        }];
        let active: HashSet<String> = ["acct_agy1".to_string()].into_iter().collect();

        let rendered = export_accounts_bundle(
            &accounts,
            &nodes,
            &active,
            &AccountExportOptions {
                format: AccountExportFormat::Json,
                secret_level: AccountExportSecretLevel::Full,
                include_short_lived_access_token: false,
                ..Default::default()
            },
        )
        .expect("json export");

        assert_eq!(rendered.count, 4);
        assert!(rendered.content.contains("aph-accounts-bundle-v1"));
        // Antigravity 默认不导出短期 AT，但保留 RT / 密码 / 辅邮 / 2FA
        assert!(rendered.content.contains("1//0g_SAMPLE_AGY_REFRESH_TOKEN_123456"));
        assert!(!rendered.content.contains("ya29.SHORT_LIVED_ACCESS_TOKEN"));
        assert!(rendered.content.contains("SuperSecret#2026"));
        assert!(rendered.content.contains("JBSWY3DPEHPK3PXP"));
        // Cursor 无 RT，必须自动保留长效 AT
        assert!(rendered.content.contains("cursor_long_token"));
        // Kiro 必须保留 extra_secrets 中的 client_id / client_secret
        assert!(rendered.content.contains("cid_kiro_001"));
        assert!(rendered.content.contains("csec_kiro_999"));
        // 遮罩预览绝不能泄露真实凭据
        assert!(!rendered.masked_preview.contains("SuperSecret#2026"));
        assert!(!rendered.masked_preview.contains("1//0g_SAMPLE_AGY_REFRESH_TOKEN_123456"));
        assert!(!rendered.masked_preview.contains("sk-deepseek-live-secret-8888"));

        // 对称解析验证
        let parsed = parse_aph_accounts_bundle(&rendered.content, "antigravity").expect("parse bundle");
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].platform, "antigravity");
        assert_eq!(parsed[0].membership_expires_at.as_deref(), Some("2027-01-24"));
        assert_eq!(parsed[0].account_password.as_deref(), Some("SuperSecret#2026"));
        assert_eq!(parsed[0].recovery_email.as_deref(), Some("backup@outlook.com"));
        assert_eq!(parsed[0].totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));
        assert_eq!(parsed[1].platform, "cursor");
        assert_eq!(
            parsed[1].access_token.as_deref(),
            Some("eyJhbGciOiJIUzI1NiJ9.cursor_long_token.sig")
        );
        assert_eq!(parsed[2].platform, "kiro");
        assert_eq!(
            parsed[2].extra_secrets.get("kiro_client_secret").map(String::as_str),
            Some("csec_kiro_999")
        );
        assert_eq!(parsed[3].platform, "deepseek-harness");
        assert_eq!(
            parsed[3].api_key.as_deref(),
            Some("sk-deepseek-live-secret-8888")
        );
        assert_eq!(
            parsed[3].api_base_url.as_deref(),
            Some("https://api.deepseek.com/v1")
        );
    }

    #[test]
    fn redacted_mode_leaks_zero_secrets_and_csv_prevents_formula_injection() {
        let accounts = sample_accounts();
        let active = HashSet::new();

        let csv_redacted = export_accounts_bundle(
            &accounts,
            &[],
            &active,
            &AccountExportOptions {
                format: AccountExportFormat::Csv,
                secret_level: AccountExportSecretLevel::Redacted,
                mask_emails_in_redacted: true,
                ..Default::default()
            },
        )
        .expect("csv redacted");

        assert!(csv_redacted.content.starts_with('\u{FEFF}'));
        // 零明文凭据泄露
        for secret in [
            "1//0g_SAMPLE_AGY_REFRESH_TOKEN_123456",
            "ya29.SHORT_LIVED_ACCESS_TOKEN",
            "SuperSecret#2026",
            "JBSWY3DPEHPK3PXP",
            "cursor_long_token",
            "cid_kiro_001",
            "csec_kiro_999",
            "sk-deepseek-live-secret-8888",
            "alice.pro@gmail.com",
        ] {
            assert!(
                !csv_redacted.content.contains(secret),
                "脱敏模式不得包含敏感串: {secret}"
            );
        }
        // 公式注入防护：+SUM(1,2) 与 =CMD... 必须被前置单引号转义
        assert!(csv_redacted.content.contains("'+SUM(1,2) 备注"));
        assert!(csv_redacted.content.contains("'=C***@evil.com"));
        assert!(csv_redacted.content.contains("88%"));
        assert!(csv_redacted.content.contains("64%"));
        assert!(csv_redacted.content.contains("2027-01-24"));
    }

    #[test]
    fn aphbak_encryption_decryption_and_wrong_passphrase_rejection() {
        let accounts = sample_accounts();
        let rendered = export_accounts_bundle(
            &accounts,
            &[],
            &HashSet::new(),
            &AccountExportOptions {
                format: AccountExportFormat::EncryptedAphbak,
                secret_level: AccountExportSecretLevel::Full,
                passphrase: Some("my-strong-pass-2026".to_string()),
                ..Default::default()
            },
        )
        .expect("aphbak export");

        assert!(is_encrypted_accounts_aphbak(&rendered.content));
        assert!(!rendered.content.contains("SuperSecret#2026"));
        assert!(!rendered.content.contains("alice.pro@gmail.com"));

        // 错误口令必须拒绝
        assert!(decrypt_accounts_aphbak(&rendered.content, "wrong-pass").is_err());

        // 正确口令无损还原
        let decrypted =
            decrypt_accounts_aphbak(&rendered.content, "my-strong-pass-2026").expect("decrypt ok");
        assert!(is_aph_accounts_bundle(&decrypted));
        let parsed = parse_aph_accounts_bundle(&decrypted, "antigravity").expect("bundle");
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].account_password.as_deref(), Some("SuperSecret#2026"));
    }

    #[test]
    fn txt_delimited_exports_and_filename_guard_works() {
        let accounts = sample_accounts();
        let txt = export_accounts_bundle(
            &accounts,
            &[],
            &HashSet::new(),
            &AccountExportOptions {
                format: AccountExportFormat::TxtDelimited,
                secret_level: AccountExportSecretLevel::Full,
                delimiter: "----".to_string(),
                ..Default::default()
            },
        )
        .expect("txt export");

        let lines: Vec<&str> = txt.content.lines().collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(
            lines[0],
            "alice.pro@gmail.com----SuperSecret#2026----backup@outlook.com----JBSWY3DPEHPK3PXP----1//0g_SAMPLE_AGY_REFRESH_TOKEN_123456"
        );
        // 导出的 Antigravity 行可被原导入解析器 100% 识别
        let re_parsed = crate::agy_accounts::parse_account_import_batch(lines[0]);
        assert_eq!(re_parsed.len(), 1);
        assert!(re_parsed[0].valid);
        assert_eq!(re_parsed[0].email.as_deref(), Some("alice.pro@gmail.com"));
        assert_eq!(re_parsed[0].account_password.as_deref(), Some("SuperSecret#2026"));
        assert_eq!(re_parsed[0].recovery_email.as_deref(), Some("backup@outlook.com"));
        assert_eq!(re_parsed[0].totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));

        // Cursor / Copilot / Windsurf 复合列 TXT 导回必须精确还原 access_token / windsurf_api_key
        let cur_re = crate::multi_accounts::parse_platform_import_batch(
            "cursor",
            "dev@cursor.test----eyJhbGciOiJIUzI1NiJ9.cursor_long_token.sig",
        );
        assert_eq!(cur_re.len(), 1);
        assert!(cur_re[0].valid);
        assert_eq!(
            cur_re[0].access_token.as_deref(),
            Some("eyJhbGciOiJIUzI1NiJ9.cursor_long_token.sig")
        );
        assert!(cur_re[0].refresh_token.is_none());

        let cp_re = crate::multi_accounts::parse_platform_import_batch(
            "copilot",
            "octocat@github.com----gho_copilot_token_1234567890abcdef",
        );
        assert_eq!(cp_re.len(), 1);
        assert!(cp_re[0].valid);
        assert_eq!(cp_re[0].auth_mode, "device_code");
        assert_eq!(
            cp_re[0].access_token.as_deref(),
            Some("gho_copilot_token_1234567890abcdef")
        );

        let ws_re = crate::multi_accounts::parse_platform_import_batch(
            "windsurf",
            "ws@windsurf.test----sk-ws-01-windsurf_secret_token_9999",
        );
        assert_eq!(ws_re.len(), 1);
        assert!(ws_re[0].valid);
        assert_eq!(ws_re[0].auth_mode, "oauth");
        assert_eq!(
            ws_re[0].access_token.as_deref(),
            Some("sk-ws-01-windsurf_secret_token_9999")
        );
        assert_eq!(
            ws_re[0].extra_secrets.get("windsurf_api_key").map(String::as_str),
            Some("sk-ws-01-windsurf_secret_token_9999")
        );

        // 文件名白名单防护测试
        assert!(is_safe_export_filename("aph-accounts-all-20261208-123000.json"));
        assert!(is_safe_export_filename("aph-accounts-antigravity-20261208-123000.aphbak"));
        assert!(!is_safe_export_filename("../secret.json"));
        assert!(!is_safe_export_filename("aph-accounts-all.exe"));
        assert!(!is_safe_export_filename("C:\\Users\\test\\aph-accounts-1.json"));
    }

    #[test]
    fn external_accounts_credentials_bundle_parses_multi_platform_and_skips_legacy_accounts_array() {
        let external_raw = serde_json::json!({
            "exported_at": "2026-08-01T14:55:53Z",
            "proxies": [],
            "accounts": [
                {
                    "name": "codex.ext@outlook.com",
                    "platform": "openai",
                    "type": "oauth",
                    "credentials": {
                        "access_token": "at_ext_codex_01",
                        "refresh_token": "rt.1.ext_codex_01",
                        "id_token": "idt_ext_codex_01",
                        "chatgpt_account_id": "39c8cf89-a45a-40f8-a0a1-10ff459d4917",
                        "email": "codex.ext@outlook.com",
                        "expires_at": 1_786_459_299i64,
                        "plan_type": "k12"
                    },
                    "extra": {
                        "email": "codex.ext@outlook.com",
                        "workspace_id": "39c8cf89-a45a-40f8-a0a1-10ff459d4917"
                    },
                    "concurrency": 10,
                    "priority": 1
                },
                {
                    "name": "Anthropic 中转",
                    "platform": "anthropic",
                    "type": "apikey",
                    "credentials": {
                        "api_key": "sk-ant-api03-ext-9999",
                        "base_url": "https://relay.anthropic.example/v1"
                    }
                },
                {
                    "name": "unsupported@vendor.test",
                    "platform": "unknown-vendor",
                    "type": "oauth",
                    "credentials": {
                        "refresh_token": "rt_unknown_01"
                    }
                }
            ]
        })
        .to_string();

        let parsed = parse_external_accounts_bundle(&external_raw, "antigravity")
            .expect("should parse external bundle");
        assert_eq!(parsed.len(), 3);

        assert!(parsed[0].valid);
        assert_eq!(parsed[0].platform, "codex");
        assert_eq!(parsed[0].auth_mode, "oauth");
        assert_eq!(parsed[0].email.as_deref(), Some("codex.ext@outlook.com"));
        assert_eq!(parsed[0].label, None);
        assert_eq!(parsed[0].plan_tier.as_deref(), Some("K12"));
        assert_eq!(parsed[0].expiry_timestamp, 1_786_459_299);
        assert_eq!(
            parsed[0].provider_meta.get("chatgpt_account_id").map(String::as_str),
            Some("39c8cf89-a45a-40f8-a0a1-10ff459d4917")
        );

        assert!(parsed[1].valid);
        assert_eq!(parsed[1].platform, "claude");
        assert_eq!(parsed[1].auth_mode, "api_key");
        assert_eq!(parsed[1].label.as_deref(), Some("Anthropic 中转"));
        assert_eq!(parsed[1].api_key.as_deref(), Some("sk-ant-api03-ext-9999"));
        assert_eq!(
            parsed[1].api_base_url.as_deref(),
            Some("https://relay.anthropic.example/v1")
        );

        assert!(!parsed[2].valid);
        assert_eq!(parsed[2].platform, "unknown-vendor");
        assert!(parsed[2]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("不支持的目标平台标识"));

        // 传统无 credentials 嵌套的 accounts 数组不应被误识别为外部跨平台导出包
        let legacy_raw = serde_json::json!({
            "accounts": [
                { "email": "legacy@example.com", "refresh_token": "rt_legacy_01" }
            ]
        })
        .to_string();
        assert!(parse_external_accounts_bundle(&legacy_raw, "codex").is_none());

        // 标准 aph-accounts-bundle-v1 也不应由外部导出包解析器截胡
        let aph_bundle_raw = serde_json::json!({
            "format": ACCOUNT_EXPORT_JSON_FORMAT,
            "accounts": [
                {
                    "platform": "codex",
                    "email": "bundle@example.com",
                    "refresh_token": "rt_bundle_01",
                    "credentials": { "refresh_token": "rt_bundle_01" }
                }
            ]
        })
        .to_string();
        assert!(parse_external_accounts_bundle(&aph_bundle_raw, "codex").is_none());
    }
}
