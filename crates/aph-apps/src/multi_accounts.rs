//! 多应用账号管理统一核心引擎（Phase 1：Codex / ChatGPT + Claude Code + Gemini CLI，并兼容 Antigravity）
//! - 严格经由账号独立绑定节点（UpstreamConnector::connect_chain）执行 OAuth 换码、Device Code 轮询、Token 续期与官方配额查询
//! - 零第三方 client_secret 硬编码（全部使用公开 PKCE / Device Flow / 本机自动发现）
//! - 原子凭据切换 + 失败自动回滚 + 代理接管配置无损保留

use crate::agy_accounts::{
    decode_jwt_email_unverified, http_json_over_node, normalize_totp_secret, OAuthError,
    OAuthTokenResponse,
};
use aph_core::{
    AccountQuotaBucket, AccountQuotaSnapshot, IsolationSettings, ManagedAccount, ProxyNode,
};
use aph_net::UpstreamConnector;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
use base64::Engine;
use chrono::{DateTime, Local, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use url::Url;

// ==================== 1. 平台元数据与能力注册表 ====================

pub const PLATFORM_ANTIGRAVITY: &str = "antigravity";
pub const PLATFORM_CODEX: &str = "codex";
pub const PLATFORM_CLAUDE: &str = "claude";
pub const PLATFORM_GEMINI_CLI: &str = "gemini-cli";
pub use crate::phase2_accounts::{PLATFORM_COPILOT, PLATFORM_CURSOR, PLATFORM_KIRO};
pub use crate::phase3_accounts::{
    PLATFORM_CODEBUDDY, PLATFORM_TRAE, PLATFORM_WINDSURF, PLATFORM_ZED,
};
pub use crate::phase4_accounts::{
    CLI_API_KEY_PLATFORMS, PLATFORM_DEEPSEEK_HARNESS, PLATFORM_GROK_BUILD, PLATFORM_HERMES,
    PLATFORM_KIMI_CODE, PLATFORM_MINIMAX_CODE, PLATFORM_OH_MY_PI, PLATFORM_OPENCLAW,
    PLATFORM_OPENCODE, PLATFORM_PI,
};

pub const PHASE1_PLATFORMS: &[&str] = &[
    PLATFORM_ANTIGRAVITY,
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
    PLATFORM_GROK_BUILD,
    PLATFORM_OPENCODE,
    PLATFORM_OPENCLAW,
    PLATFORM_HERMES,
    PLATFORM_PI,
    PLATFORM_MINIMAX_CODE,
    PLATFORM_KIMI_CODE,
    PLATFORM_DEEPSEEK_HARNESS,
    PLATFORM_OH_MY_PI,
];

/// 将前端/路由/席位别名规范化为统一平台 ID
pub fn normalize_platform_id(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "antigravity" | "agy" => Some(PLATFORM_ANTIGRAVITY),
        "codex" | "chatgpt" | "chatgpt-desktop" | "openai" => Some(PLATFORM_CODEX),
        "claude" | "claude-code" | "claude-desktop" | "anthropic" => Some(PLATFORM_CLAUDE),
        "gemini-cli" | "gemini" => Some(PLATFORM_GEMINI_CLI),
        "cursor" => Some(PLATFORM_CURSOR),
        "copilot" | "github-copilot" | "github_copilot" | "vscode-copilot" => {
            Some(PLATFORM_COPILOT)
        }
        "kiro" => Some(PLATFORM_KIRO),
        "windsurf" | "codeium" => Some(PLATFORM_WINDSURF),
        "zed" => Some(PLATFORM_ZED),
        "trae" | "trae-cn" | "trae_cn" => Some(PLATFORM_TRAE),
        "codebuddy" | "codebuddy-cn" | "codebuddy_cn" => Some(PLATFORM_CODEBUDDY),
        "grok-build" | "grok" | "xai" => Some(PLATFORM_GROK_BUILD),
        "opencode" => Some(PLATFORM_OPENCODE),
        "openclaw" => Some(PLATFORM_OPENCLAW),
        "hermes" => Some(PLATFORM_HERMES),
        "pi" => Some(PLATFORM_PI),
        "minimax-code" | "minimax" => Some(PLATFORM_MINIMAX_CODE),
        "kimi-code" | "kimi" | "moonshot" => Some(PLATFORM_KIMI_CODE),
        "deepseek-harness" | "deepseek" => Some(PLATFORM_DEEPSEEK_HARNESS),
        "oh-my-pi" | "omp" => Some(PLATFORM_OH_MY_PI),
        _ => None,
    }
}

/// 由平台 ID 映射到主代理席位 ID
pub fn platform_primary_seat_id(platform: &str) -> &'static str {
    let norm = normalize_platform_id(platform).unwrap_or(PLATFORM_ANTIGRAVITY);
    if let Some(spec) = crate::phase4_accounts::find_cli_api_key_spec(norm) {
        return spec.seat_id;
    }
    match norm {
        PLATFORM_CODEX => "chatgpt",
        PLATFORM_CLAUDE => "claude",
        PLATFORM_GEMINI_CLI => "gemini-cli",
        PLATFORM_CURSOR => "cursor",
        PLATFORM_COPILOT => "vscode-copilot",
        PLATFORM_KIRO => "kiro",
        PLATFORM_WINDSURF => "windsurf",
        PLATFORM_ZED => "zed",
        PLATFORM_TRAE => "trae",
        PLATFORM_CODEBUDDY => "codebuddy",
        _ => "agy",
    }
}

pub fn platform_display_name(platform: &str) -> &'static str {
    let norm = normalize_platform_id(platform).unwrap_or(PLATFORM_ANTIGRAVITY);
    if let Some(spec) = crate::phase4_accounts::find_cli_api_key_spec(norm) {
        return spec.display_name;
    }
    match norm {
        PLATFORM_CODEX => "Codex / ChatGPT",
        PLATFORM_CLAUDE => "Claude Code",
        PLATFORM_GEMINI_CLI => "Gemini CLI",
        PLATFORM_CURSOR => "Cursor",
        PLATFORM_COPILOT => "GitHub Copilot",
        PLATFORM_KIRO => "Kiro",
        PLATFORM_WINDSURF => "Windsurf",
        PLATFORM_ZED => "Zed",
        PLATFORM_TRAE => "Trae",
        PLATFORM_CODEBUDDY => "CodeBuddy",
        _ => "Antigravity",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCapabilitiesDto {
    pub platform: String,
    pub display_name: String,
    pub seat_id: String,
    pub is_cli: bool,
    pub supports_oauth: bool,
    pub supports_device_code: bool,
    pub supports_api_key: bool,
    pub supports_local_capture: bool,
    pub supports_import: bool,
    pub supports_isolated_launch: bool,
    pub credential_path_hint: String,
}

pub fn list_phase1_platform_capabilities() -> Vec<PlatformCapabilitiesDto> {
    let mut list = vec![
        PlatformCapabilitiesDto {
            platform: PLATFORM_ANTIGRAVITY.to_string(),
            display_name: "Antigravity".to_string(),
            seat_id: "agy".to_string(),
            is_cli: false,
            supports_oauth: true,
            supports_device_code: false,
            supports_api_key: false,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: false,
            credential_path_hint: "系统凭据管理器 / jetski-standalone-oauth-token".to_string(),
        },
        PlatformCapabilitiesDto {
            platform: PLATFORM_CODEX.to_string(),
            display_name: "Codex / ChatGPT".to_string(),
            seat_id: "chatgpt".to_string(),
            is_cli: true,
            supports_oauth: true,
            supports_device_code: true,
            supports_api_key: true,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: false,
            credential_path_hint: "~/.codex/auth.json".to_string(),
        },
        PlatformCapabilitiesDto {
            platform: PLATFORM_CLAUDE.to_string(),
            display_name: "Claude Code".to_string(),
            seat_id: "claude".to_string(),
            is_cli: true,
            supports_oauth: true,
            supports_device_code: false,
            supports_api_key: true,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: false,
            credential_path_hint: "~/.claude/.credentials.json / settings.json".to_string(),
        },
        PlatformCapabilitiesDto {
            platform: PLATFORM_GEMINI_CLI.to_string(),
            display_name: "Gemini CLI".to_string(),
            seat_id: "gemini-cli".to_string(),
            is_cli: true,
            supports_oauth: true,
            supports_device_code: false,
            supports_api_key: true,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: true,
            credential_path_hint: "~/.gemini/oauth_creds.json".to_string(),
        },
        PlatformCapabilitiesDto {
            platform: PLATFORM_CURSOR.to_string(),
            display_name: "Cursor".to_string(),
            seat_id: "cursor".to_string(),
            is_cli: false,
            supports_oauth: true,
            supports_device_code: false,
            supports_api_key: false,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: false,
            credential_path_hint: "Cursor/User/globalStorage/state.vscdb".to_string(),
        },
        PlatformCapabilitiesDto {
            platform: PLATFORM_COPILOT.to_string(),
            display_name: "GitHub Copilot".to_string(),
            seat_id: "vscode-copilot".to_string(),
            is_cli: false,
            supports_oauth: false,
            supports_device_code: true,
            supports_api_key: false,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: true,
            credential_path_hint: "github-copilot/hosts.json".to_string(),
        },
        PlatformCapabilitiesDto {
            platform: PLATFORM_KIRO.to_string(),
            display_name: "Kiro".to_string(),
            seat_id: "kiro".to_string(),
            is_cli: false,
            supports_oauth: false,
            supports_device_code: true,
            supports_api_key: false,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: false,
            credential_path_hint: "~/.aws/sso/cache/kiro-auth-token.json".to_string(),
        },
        PlatformCapabilitiesDto {
            platform: PLATFORM_WINDSURF.to_string(),
            display_name: "Windsurf".to_string(),
            seat_id: "windsurf".to_string(),
            is_cli: false,
            supports_oauth: true,
            supports_device_code: false,
            supports_api_key: true,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: false,
            credential_path_hint: "Windsurf/User/globalStorage/state.vscdb".to_string(),
        },
        PlatformCapabilitiesDto {
            platform: PLATFORM_ZED.to_string(),
            display_name: "Zed".to_string(),
            seat_id: "zed".to_string(),
            is_cli: false,
            supports_oauth: true,
            supports_device_code: false,
            supports_api_key: false,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: false,
            credential_path_hint: "Windows Credential Manager (zed:url=https://zed.dev)".to_string(),
        },
        PlatformCapabilitiesDto {
            platform: PLATFORM_TRAE.to_string(),
            display_name: "Trae".to_string(),
            seat_id: "trae".to_string(),
            is_cli: false,
            supports_oauth: true,
            supports_device_code: false,
            supports_api_key: false,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: false,
            credential_path_hint: "Trae/User/globalStorage/storage.json".to_string(),
        },
        PlatformCapabilitiesDto {
            platform: PLATFORM_CODEBUDDY.to_string(),
            display_name: "CodeBuddy".to_string(),
            seat_id: "codebuddy".to_string(),
            is_cli: false,
            supports_oauth: true,
            supports_device_code: false,
            supports_api_key: false,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: false,
            credential_path_hint: "CodeBuddy/.../state.vscdb & ~/.codebuddy/auth.json".to_string(),
        },
    ];
    for spec in CLI_API_KEY_PLATFORMS {
        list.push(PlatformCapabilitiesDto {
            platform: spec.platform.to_string(),
            display_name: spec.display_name.to_string(),
            seat_id: spec.seat_id.to_string(),
            is_cli: true,
            supports_oauth: false,
            supports_device_code: false,
            supports_api_key: true,
            supports_local_capture: true,
            supports_import: true,
            supports_isolated_launch: false,
            credential_path_hint: spec.credential_path_hint.to_string(),
        });
    }
    list
}

// ==================== 2. 通用 PKCE / JWT / 原子文件工具 ====================

/// 生成标准 RFC 7636 PKCE (code_verifier, S256 code_challenge)
pub fn generate_pkce_pair() -> (String, String) {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let verifier = BASE64_URL.encode(bytes);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = BASE64_URL.encode(digest);
    (verifier, challenge)
}

pub fn decode_jwt_payload_unverified(jwt: &str) -> Option<Value> {
    let mut parts = jwt.trim().split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let bytes = BASE64_URL.decode(payload_b64.as_bytes()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn format_reset_countdown_from_ts(reset_ts: i64, now_ts: i64) -> String {
    let diff = reset_ts - now_ts;
    if diff <= 60 {
        return "即将重置".to_string();
    }
    let hours = diff / 3600;
    let mins = (diff % 3600) / 60;
    if hours >= 24 {
        let days = hours / 24;
        format!("{days}d{}h 重置", hours % 24)
    } else if hours > 0 {
        format!("{hours}h{mins:02}m 重置")
    } else {
        format!("{mins}m 重置")
    }
}

pub(crate) fn tone_for_remaining(pct: i32) -> String {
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

pub(crate) fn form_urlencode(pairs: &[(&str, &str)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

pub(crate) fn resolve_home_dir(custom_home: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(h) = custom_home {
        return Ok(h.to_path_buf());
    }
    dirs::home_dir().ok_or_else(|| "无法定位用户主目录".to_string())
}

pub(crate) fn atomic_write_bytes(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败 ({}): {e}", parent.display()))?;
    }
    let tmp = path.with_extension(format!(
        "aph_tmp_{}",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    {
        use std::io::Write;
        let mut f = fs::File::create(&tmp).map_err(|e| format!("创建临时凭据文件失败: {e}"))?;
        f.write_all(content)
            .map_err(|e| format!("写入临时凭据文件失败: {e}"))?;
        let _ = f.sync_all();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        // Windows 覆盖已存在文件时尝试先备份再落盘
        let backup = path.with_extension("aph_bak");
        let had_orig = path.exists();
        if had_orig {
            let _ = fs::remove_file(&backup);
            let _ = fs::rename(path, &backup);
        }
        if let Err(e2) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            if had_orig && backup.exists() {
                let _ = fs::rename(&backup, path);
            }
            return Err(format!("原子替换凭据文件失败: {e} / {e2}"));
        }
        let _ = fs::remove_file(&backup);
    }
    Ok(())
}

/// 统一本机捕获到的活跃凭据快照
#[derive(Debug, Clone, Default)]
pub struct LocalPlatformCredential {
    pub platform: String,
    pub auth_mode: String,
    pub email: String,
    pub display_name: Option<String>,
    pub plan_tier: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    pub api_key: Option<String>,
    pub expiry_timestamp: i64,
    pub provider_meta: BTreeMap<String, String>,
    pub extra_secrets: BTreeMap<String, String>,
    pub note: Option<String>,
}

/// 通用多平台导入解析条目
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformImportItem {
    pub line_number: usize,
    pub email: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    pub auth_mode: String,
    #[serde(default)]
    pub plan_tier: Option<String>,
    pub refresh_token: Option<String>,
    pub access_token: Option<String>,
    pub id_token: Option<String>,
    #[serde(default)]
    pub expiry_timestamp: i64,
    pub api_key: Option<String>,
    pub api_base_url: Option<String>,
    pub account_password: Option<String>,
    pub recovery_email: Option<String>,
    pub totp_secret: Option<String>,
    pub label: Option<String>,
    pub provider_meta: BTreeMap<String, String>,
    #[serde(default)]
    pub extra_secrets: BTreeMap<String, String>,
    pub valid: bool,
    pub error: Option<String>,
}

// ==================== 3. Codex / ChatGPT 多账号引擎（对标 cockpit-tools） ====================

pub const CODEX_OAUTH_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const CODEX_OAUTH_AUTH_URL: &str = "https://auth.openai.com/oauth/authorize";
pub const CODEX_OAUTH_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub const CODEX_OAUTH_SCOPES: &str =
    "openid profile email offline_access api.connectors.read api.connectors.invoke";
pub const CODEX_OAUTH_ORIGINATOR: &str = "Codex Desktop";
pub const CODEX_OAUTH_CALLBACK_PORT: u16 = 1455;
pub const CODEX_DEVICE_USERCODE_URL: &str =
    "https://auth.openai.com/api/accounts/deviceauth/usercode";
pub const CODEX_DEVICE_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/deviceauth/token";
pub const CODEX_DEVICE_VERIFICATION_URL: &str = "https://auth.openai.com/codex/device";
pub const CODEX_DEVICE_REDIRECT_URI: &str = "https://auth.openai.com/deviceauth/callback";
pub const CODEX_WHAM_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";

fn codex_identity_ua() -> String {
    format!(
        "{}/{} ({}; {})",
        CODEX_OAUTH_ORIGINATOR,
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

#[derive(Debug, Clone, Default)]
pub struct CodexJwtClaims {
    pub email: Option<String>,
    pub name: Option<String>,
    pub chatgpt_account_id: Option<String>,
    pub plan_type: Option<String>,
    pub subscription_active_until: Option<String>,
    pub exp: i64,
}

pub fn extract_codex_jwt_claims(id_token: Option<&str>, access_token: Option<&str>) -> CodexJwtClaims {
    let mut claims = CodexJwtClaims::default();
    for tok in [id_token, access_token].into_iter().flatten() {
        let Some(val) = decode_jwt_payload_unverified(tok) else {
            continue;
        };
        if claims.email.is_none() {
            claims.email = val
                .get("email")
                .and_then(Value::as_str)
                .or_else(|| {
                    val.get("https://api.openai.com/profile")
                        .and_then(|p| p.get("email"))
                        .and_then(Value::as_str)
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        if claims.name.is_none() {
            claims.name = val
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        if let Some(auth_obj) = val.get("https://api.openai.com/auth").and_then(Value::as_object) {
            if claims.chatgpt_account_id.is_none() {
                claims.chatgpt_account_id = auth_obj
                    .get("chatgpt_account_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
            }
            if claims.plan_type.is_none() {
                claims.plan_type = auth_obj
                    .get("chatgpt_plan_type")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_ascii_uppercase());
            }
            if claims.subscription_active_until.is_none() {
                claims.subscription_active_until = auth_obj
                    .get("chatgpt_subscription_active_until")
                    .and_then(Value::as_str)
                    .and_then(|s| aph_core::normalize_membership_expires_at(s).ok());
            }
        }
        if claims.exp <= 0 {
            if let Some(e) = val.get("exp").and_then(Value::as_i64) {
                claims.exp = e;
            }
        }
    }
    claims
}

pub fn build_codex_oauth_authorize_url(
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> Result<String, String> {
    let mut url = Url::parse(CODEX_OAUTH_AUTH_URL).map_err(|e| e.to_string())?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", CODEX_OAUTH_CLIENT_ID)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", CODEX_OAUTH_SCOPES)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("id_token_add_organizations", "true")
        .append_pair("codex_cli_simplified_flow", "true")
        .append_pair("originator", CODEX_OAUTH_ORIGINATOR)
        .append_pair("state", state);
    Ok(url.to_string())
}

fn parse_openai_oauth_response(status: u16, body: &str) -> Result<OAuthTokenResponse, OAuthError> {
    let val: Value = serde_json::from_str(body)
        .map_err(|_| OAuthError::Protocol(format!("OpenAI OAuth 返回非 JSON 响应 (HTTP {status})")))?;
    if !(200..300).contains(&status) {
        let code = val
            .get("error")
            .and_then(|e| e.as_str().or_else(|| e.get("code").and_then(Value::as_str)))
            .unwrap_or("oauth_error");
        let desc = val
            .get("error_description")
            .and_then(Value::as_str)
            .or_else(|| val.get("error").and_then(|e| e.get("message")).and_then(Value::as_str))
            .unwrap_or("OpenAI OAuth 拒绝了该请求");
        if code.eq_ignore_ascii_case("invalid_grant")
            || code.eq_ignore_ascii_case("refresh_token_reused")
            || code.eq_ignore_ascii_case("refresh_token_expired")
        {
            return Err(OAuthError::Revoked(format!(
                "Codex Refresh Token 已失效 ({code}: {desc})"
            )));
        }
        return Err(OAuthError::Protocol(format!(
            "OpenAI OAuth 返回 HTTP {status} ({code}): {desc}"
        )));
    }
    let access_token = val
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("OpenAI OAuth 响应缺少 access_token".to_string()))?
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
    let expires_in = val.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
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

pub async fn exchange_codex_auth_code(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
    endpoint_override: Option<&str>,
) -> Result<OAuthTokenResponse, OAuthError> {
    let endpoint = endpoint_override.unwrap_or(CODEX_OAUTH_TOKEN_URL);
    let ua = codex_identity_ua();
    let form = form_urlencode(&[
        ("grant_type", "authorization_code"),
        ("client_id", CODEX_OAUTH_CLIENT_ID),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", code_verifier),
    ]);
    let (status, body) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        endpoint,
        &[("User-Agent", &ua), ("originator", CODEX_OAUTH_ORIGINATOR)],
        Some(("application/x-www-form-urlencoded", &form)),
    )
    .await?;
    parse_openai_oauth_response(status, &body)
}

pub async fn refresh_codex_access_token(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    refresh_token: &str,
    endpoint_override: Option<&str>,
) -> Result<OAuthTokenResponse, OAuthError> {
    let endpoint = endpoint_override.unwrap_or(CODEX_OAUTH_TOKEN_URL);
    let ua = codex_identity_ua();
    let form = form_urlencode(&[
        ("grant_type", "refresh_token"),
        ("client_id", CODEX_OAUTH_CLIENT_ID),
        ("refresh_token", refresh_token),
    ]);
    let (status, body) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        endpoint,
        &[("User-Agent", &ua), ("originator", CODEX_OAUTH_ORIGINATOR)],
        Some(("application/x-www-form-urlencoded", &form)),
    )
    .await?;
    parse_openai_oauth_response(status, &body)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexDeviceAuthStart {
    pub device_auth_id: String,
    pub user_code: String,
    pub verification_url: String,
    pub interval_seconds: u64,
}

#[derive(Debug, Clone)]
pub enum CodexDevicePollOutcome {
    Pending,
    Authorized {
        authorization_code: String,
        code_verifier: String,
    },
    Error(String),
}

pub async fn start_codex_device_auth(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
) -> Result<CodexDeviceAuthStart, OAuthError> {
    let ua = codex_identity_ua();
    let payload = json!({ "client_id": CODEX_OAUTH_CLIENT_ID }).to_string();
    let (status, body) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        CODEX_DEVICE_USERCODE_URL,
        &[("User-Agent", &ua), ("originator", CODEX_OAUTH_ORIGINATOR)],
        Some(("application/json", &payload)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(OAuthError::Protocol(format!(
            "申请 Codex Device Code 失败 (HTTP {status}): {}",
            body.chars().take(160).collect::<String>()
        )));
    }
    let val: Value = serde_json::from_str(&body)
        .map_err(|_| OAuthError::Protocol("Device Code 接口返回非 JSON".to_string()))?;
    let device_auth_id = val
        .get("device_auth_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("缺少 device_auth_id".to_string()))?
        .to_string();
    let user_code = val
        .get("user_code")
        .or_else(|| val.get("usercode"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("缺少 user_code".to_string()))?
        .to_string();
    let interval_seconds = val
        .get("interval")
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(5)
        .clamp(3, 15);
    Ok(CodexDeviceAuthStart {
        device_auth_id,
        user_code,
        verification_url: CODEX_DEVICE_VERIFICATION_URL.to_string(),
        interval_seconds,
    })
}

pub async fn poll_codex_device_auth(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    device_auth_id: &str,
    user_code: &str,
) -> CodexDevicePollOutcome {
    let ua = codex_identity_ua();
    let payload = json!({
        "device_auth_id": device_auth_id,
        "user_code": user_code
    })
    .to_string();
    let res = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        CODEX_DEVICE_TOKEN_URL,
        &[("User-Agent", &ua), ("originator", CODEX_OAUTH_ORIGINATOR)],
        Some(("application/json", &payload)),
    )
    .await;
    let Ok((status, body)) = res else {
        return CodexDevicePollOutcome::Pending;
    };
    if status == 403 || status == 404 || status == 428 || status == 429 {
        return CodexDevicePollOutcome::Pending;
    }
    if !(200..300).contains(&status) {
        if body.contains("authorization_pending") || body.contains("slow_down") {
            return CodexDevicePollOutcome::Pending;
        }
        return CodexDevicePollOutcome::Error(format!("Device Code 授权失败 (HTTP {status})"));
    }
    let Ok(val) = serde_json::from_str::<Value>(&body) else {
        return CodexDevicePollOutcome::Pending;
    };
    let code = val
        .get("authorization_code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let verifier = val
        .get("code_verifier")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (code, verifier) {
        (Some(c), Some(v)) => CodexDevicePollOutcome::Authorized {
            authorization_code: c.to_string(),
            code_verifier: v.to_string(),
        },
        _ => CodexDevicePollOutcome::Pending,
    }
}

/// 解析官方 chatgpt.com/backend-api/wham/usage 响应为统一 AccountQuotaSnapshot
pub fn parse_codex_wham_quota_snapshot(body: &str, now_ts: i64) -> Option<AccountQuotaSnapshot> {
    let val: Value = serde_json::from_str(body).ok()?;
    let raw_plan = val
        .get("plan_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (plan_tier, plan_label) = match raw_plan.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("pro") => (Some("PRO".to_string()), Some("ChatGPT Pro".to_string())),
        Some("plus") => (Some("PLUS".to_string()), Some("ChatGPT Plus".to_string())),
        Some("team") => (Some("TEAM".to_string()), Some("ChatGPT Team".to_string())),
        Some("enterprise") => (
            Some("ENTERPRISE".to_string()),
            Some("ChatGPT Enterprise".to_string()),
        ),
        Some("free") => (Some("FREE".to_string()), Some("ChatGPT Free".to_string())),
        Some(other) => (Some(other.to_ascii_uppercase()), Some(format!("ChatGPT {other}"))),
        None => (None, None),
    };

    let mut buckets = Vec::new();
    let parse_win = |win: &Value, key: &str, label: &str, period: &str| -> Option<AccountQuotaBucket> {
        let used = win.get("used_percent").and_then(Value::as_f64)?;
        let rem = (100.0 - used.clamp(0.0, 100.0)).round() as i32;
        let reset_ts = win.get("reset_at").and_then(Value::as_i64).or_else(|| {
            win.get("reset_after_seconds")
                .and_then(Value::as_i64)
                .map(|s| now_ts + s)
        });
        let reset_at = reset_ts.and_then(|ts| DateTime::from_timestamp(ts, 0).map(|d| d.to_rfc3339()));
        let reset_hint = reset_ts
            .map(|ts| format_reset_countdown_from_ts(ts, now_ts))
            .or_else(|| if rem >= 100 { Some("满额".to_string()) } else { None });
        Some(AccountQuotaBucket {
            key: key.to_string(),
            label: label.to_string(),
            period: Some(period.to_string()),
            remaining_percent: rem.clamp(0, 100),
            reset_at,
            reset_hint,
            blocked_by_weekly: false,
            tone: tone_for_remaining(rem),
        })
    };

    if let Some(rl) = val.get("rate_limit") {
        if let Some(p) = rl.get("primary_window") {
            if let Some(b) = parse_win(p, "codex:5h", "5h 主窗口", "5h") {
                buckets.push(b);
            }
        }
        if let Some(s) = rl.get("secondary_window") {
            if let Some(b) = parse_win(s, "codex:weekly", "7d 周窗口", "weekly") {
                buckets.push(b);
            }
        }
    }
    if let Some(cr) = val.get("code_review_rate_limit").and_then(|v| v.get("primary_window")) {
        if let Some(b) = parse_win(cr, "codex:code_review", "Code Review", "weekly") {
            buckets.push(b);
        }
    }

    // 若 7d 周窗口耗尽，联动标记 5h 主窗口阻断
    let weekly_zero = buckets
        .iter()
        .any(|b| b.key == "codex:weekly" && b.remaining_percent <= 0);
    if weekly_zero {
        for b in &mut buckets {
            if b.key == "codex:5h" {
                b.blocked_by_weekly = true;
                b.tone = "critical".to_string();
            }
        }
    }

    if plan_tier.is_none() && buckets.is_empty() {
        return None;
    }

    let subscription_expires_at = val
        .get("subscription_active_until")
        .or_else(|| val.get("chatgpt_subscription_active_until"))
        .or_else(|| val.get("current_period_end"))
        .and_then(|v| {
            v.as_str()
                .and_then(|s| aph_core::normalize_membership_expires_at(s).ok())
                .or_else(|| {
                    v.as_i64().and_then(|n| {
                        let ts = if n > 10_000_000_000 { n / 1000 } else { n };
                        aph_core::format_unix_ts_as_date(ts)
                    })
                })
        });

    Some(AccountQuotaSnapshot {
        plan_tier,
        plan_label,
        subscription_expires_at,
        buckets,
        source: "codex_wham".to_string(),
        fetched_at: Some(Local::now().fixed_offset()),
        error: None,
    })
}

pub async fn fetch_codex_plan_and_quota_checked(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    access_token: &str,
    chatgpt_account_id: Option<&str>,
) -> Result<Option<AccountQuotaSnapshot>, OAuthError> {
    if access_token.trim().is_empty() {
        return Ok(None);
    }
    let auth = format!("Bearer {}", access_token.trim());
    let ua = codex_identity_ua();
    let mut headers: Vec<(&str, &str)> = vec![
        ("Authorization", &auth),
        ("User-Agent", &ua),
        ("originator", CODEX_OAUTH_ORIGINATOR),
    ];
    if let Some(aid) = chatgpt_account_id.map(str::trim).filter(|s| !s.is_empty()) {
        headers.push(("ChatGPT-Account-Id", aid));
    }
    let (status, body) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "GET",
        CODEX_WHAM_USAGE_URL,
        &headers,
        None,
    )
    .await?;
    if status == 429 {
        return Err(OAuthError::RateLimited(
            "Codex wham/usage 接口限流 (HTTP 429)".to_string(),
        ));
    }
    if !(200..300).contains(&status) {
        return Ok(None);
    }
    Ok(parse_codex_wham_quota_snapshot(&body, Utc::now().timestamp()))
}

pub async fn fetch_codex_plan_and_quota(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    access_token: &str,
    chatgpt_account_id: Option<&str>,
) -> Option<AccountQuotaSnapshot> {
    fetch_codex_plan_and_quota_checked(connector, relay, landing, iso, access_token, chatgpt_account_id)
        .await
        .ok()
        .flatten()
}

pub fn codex_home_dir(custom_home: Option<&Path>) -> Result<PathBuf, String> {
    if custom_home.is_none() {
        if let Ok(env_dir) = std::env::var("CODEX_HOME") {
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed));
            }
        }
    }
    Ok(resolve_home_dir(custom_home)?.join(".codex"))
}

pub fn read_local_codex_credential(
    custom_home: Option<&Path>,
) -> Result<Option<LocalPlatformCredential>, String> {
    let dir = codex_home_dir(custom_home)?;
    let auth_path = dir.join("auth.json");
    if !auth_path.is_file() {
        let encrypted_age = dir.join("secrets").join("codex_auth.age");
        if encrypted_age.is_file() {
            return Err(
                "检测到新版 Codex 加密凭据文件 (~/.codex/secrets/codex_auth.age)，请使用「OAuth PKCE / Device Code 授权」直接添加账号，或在 ~/.codex/config.toml 中设置 features.secret_auth_storage = false 后再捕获。"
                    .to_string(),
            );
        }
        return Ok(None);
    }
    let raw = fs::read_to_string(&auth_path).map_err(|e| format!("读取 ~/.codex/auth.json 失败: {e}"))?;
    let val: Value = serde_json::from_str(&raw).map_err(|_| "解析 ~/.codex/auth.json 失败".to_string())?;

    let tokens = val.get("tokens").and_then(Value::as_object);
    let access_token = tokens
        .and_then(|t| t.get("access_token"))
        .or_else(|| val.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let refresh_token = tokens
        .and_then(|t| t.get("refresh_token"))
        .or_else(|| val.get("refresh_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let id_token = tokens
        .and_then(|t| t.get("id_token"))
        .or_else(|| val.get("id_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let account_id = tokens
        .and_then(|t| t.get("account_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let api_key = val
        .get("OPENAI_API_KEY")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if access_token.is_none() && refresh_token.is_none() && api_key.is_none() {
        return Ok(None);
    }

    let claims = extract_codex_jwt_claims(id_token.as_deref(), access_token.as_deref());
    let mut meta = BTreeMap::new();
    if let Some(aid) = account_id.or(claims.chatgpt_account_id) {
        meta.insert("chatgpt_account_id".to_string(), aid);
    }
    if let Some(until) = claims.subscription_active_until {
        meta.insert("subscription_active_until".to_string(), until);
    }
    let auth_mode = if access_token.is_none() && refresh_token.is_none() && api_key.is_some() {
        "api_key".to_string()
    } else {
        "oauth".to_string()
    };
    // 若存在 ~/.codex/config.toml 中的 APH 受管中转块，同步回读 api_base_url 与 model_override
    if auth_mode == "api_key" {
        if let Ok(cfg_raw) = fs::read_to_string(dir.join("config.toml")) {
            let (base_opt, model_opt) = parse_codex_managed_relay_config(&cfg_raw);
            if let Some(base) = base_opt {
                meta.insert("api_base_url".to_string(), base);
            }
            if let Some(model) = model_opt {
                meta.insert("model_override".to_string(), model);
            }
        }
    }
    let email = claims.email.unwrap_or_else(|| {
        if auth_mode == "api_key" {
            let suffix: String = api_key
                .as_deref()
                .unwrap_or("")
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!("OpenAI API Key (…{suffix})")
        } else {
            "codex-local@openai.local".to_string()
        }
    });

    Ok(Some(LocalPlatformCredential {
        platform: PLATFORM_CODEX.to_string(),
        auth_mode,
        email,
        display_name: claims.name,
        plan_tier: claims.plan_type,
        access_token,
        refresh_token,
        id_token,
        api_key,
        expiry_timestamp: claims.exp,
        provider_meta: meta,
        extra_secrets: BTreeMap::new(),
        note: None,
    }))
}

const CODEX_RELAY_HEAD_START: &str = "# >>> APH-CODEX-RELAY-HEAD >>>";
const CODEX_RELAY_HEAD_END: &str = "# <<< APH-CODEX-RELAY-HEAD <<<";
const CODEX_RELAY_PROV_START: &str = "# >>> APH-CODEX-RELAY-PROVIDER >>>";
const CODEX_RELAY_PROV_END: &str = "# <<< APH-CODEX-RELAY-PROVIDER <<<";

fn escape_toml_basic_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    for ch in raw.chars() {
        match ch {
            '\r' | '\n' | '\0' => {}
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out
}

fn strip_marked_block(raw: &str, start_marker: &str, end_marker: &str) -> String {
    let mut out_lines: Vec<&str> = Vec::new();
    let mut inside = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed == start_marker {
            inside = true;
            continue;
        }
        if trimmed == end_marker {
            inside = false;
            continue;
        }
        if !inside {
            out_lines.push(line);
        }
    }
    let joined = out_lines.join("\n");
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}\n")
    }
}

fn parse_codex_managed_relay_config(raw: &str) -> (Option<String>, Option<String>) {
    let mut base_url = None;
    let mut model = None;
    let mut in_head = false;
    let mut in_prov = false;
    for line in raw.lines() {
        let t = line.trim();
        if t == CODEX_RELAY_HEAD_START {
            in_head = true;
            continue;
        }
        if t == CODEX_RELAY_HEAD_END {
            in_head = false;
            continue;
        }
        if t == CODEX_RELAY_PROV_START {
            in_prov = true;
            continue;
        }
        if t == CODEX_RELAY_PROV_END {
            in_prov = false;
            continue;
        }
        if in_head {
            if let Some(rest) = t.strip_prefix("model =") {
                let val = rest.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    model = Some(val.to_string());
                }
            }
        } else if in_prov {
            if let Some(rest) = t.strip_prefix("base_url =") {
                let val = rest.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    base_url = Some(val.to_string());
                }
            }
        }
    }
    (base_url, model)
}

/// 无损同步 `~/.codex/config.toml` 的受管自定义中转配置块（严格遵守 TOML 作用域：顶层键置于文件头部，provider 表置于末尾；切回 OAuth 时干净剥离）
fn sync_codex_config_toml_relay(
    codex_dir: &Path,
    api_base_url: Option<&str>,
    model_override: Option<&str>,
) -> Result<Option<String>, String> {
    let config_path = codex_dir.join("config.toml");
    let existed = config_path.is_file();
    let existing = if existed {
        fs::read_to_string(&config_path)
            .map_err(|e| format!("读取 ~/.codex/config.toml 失败: {e}"))?
    } else {
        String::new()
    };

    let cleaned_1 = strip_marked_block(&existing, CODEX_RELAY_HEAD_START, CODEX_RELAY_HEAD_END);
    let cleaned = strip_marked_block(&cleaned_1, CODEX_RELAY_PROV_START, CODEX_RELAY_PROV_END);

    let clean_base = api_base_url.map(str::trim).filter(|s| !s.is_empty());
    let clean_model = model_override.map(str::trim).filter(|s| !s.is_empty());

    if clean_base.is_none() && clean_model.is_none() {
        // 切回官方 OAuth 或清空自定义中转：仅在原本含受管块时写回清理后的文件，避免无故新建空 config.toml
        if existed && cleaned != existing {
            atomic_write_bytes(&config_path, cleaned.as_bytes())?;
            return Ok(Some(format!("{} (已还原官方配置)", config_path.display())));
        }
        return Ok(None);
    }

    let mut head_lines = vec![CODEX_RELAY_HEAD_START.to_string()];
    if clean_base.is_some() {
        head_lines.push("model_provider = \"aph_relay\"".to_string());
    }
    if let Some(m) = clean_model {
        head_lines.push(format!("model = \"{}\"", escape_toml_basic_string(m)));
    }
    head_lines.push(CODEX_RELAY_HEAD_END.to_string());

    let mut final_doc = head_lines.join("\n");
    final_doc.push('\n');
    if !cleaned.trim().is_empty() {
        final_doc.push('\n');
        final_doc.push_str(cleaned.trim());
        final_doc.push('\n');
    }
    if let Some(base) = clean_base {
        final_doc.push('\n');
        final_doc.push_str(&format!(
            "{CODEX_RELAY_PROV_START}\n\
             [model_providers.aph_relay]\n\
             name = \"Agent Proxy Hub Relay\"\n\
             base_url = \"{}\"\n\
             env_key = \"OPENAI_API_KEY\"\n\
             wire_api = \"responses\"\n\
             {CODEX_RELAY_PROV_END}\n",
            escape_toml_basic_string(base)
        ));
    }

    atomic_write_bytes(&config_path, final_doc.as_bytes())?;
    Ok(Some(config_path.to_string_lossy().into_owned()))
}

/// 原子写入 ~/.codex/auth.json 与 ~/.codex/config.toml 受管中转块（支持 OAuth 与 API Key / 自定义中转双模式）
pub fn write_local_codex_credential(
    acct: &ManagedAccount,
    custom_home: Option<&Path>,
) -> Result<Vec<String>, String> {
    let dir = codex_home_dir(custom_home)?;
    let auth_path = dir.join("auth.json");
    let now_iso = Utc::now().to_rfc3339();
    let is_api_key = acct.auth_mode.eq_ignore_ascii_case("api_key");
    let payload = if is_api_key {
        let key = acct
            .api_key_secret()
            .ok_or_else(|| "该 Codex 账号缺少 API Key".to_string())?;
        json!({
            "auth_mode": "apikey",
            "OPENAI_API_KEY": key,
            "last_refresh": now_iso
        })
    } else {
        let at = acct
            .access_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "该 Codex 账号缺少有效 Access Token，请先检活刷新".to_string())?;
        let mut tokens = serde_json::Map::new();
        tokens.insert("access_token".to_string(), Value::String(at.to_string()));
        if let Some(rt) = acct.refresh_token.as_deref().filter(|s| !s.trim().is_empty()) {
            tokens.insert("refresh_token".to_string(), Value::String(rt.to_string()));
        }
        if let Some(idt) = acct.id_token.as_deref().filter(|s| !s.trim().is_empty()) {
            tokens.insert("id_token".to_string(), Value::String(idt.to_string()));
        }
        if let Some(aid) = acct
            .provider_meta
            .get("chatgpt_account_id")
            .filter(|s| !s.trim().is_empty())
        {
            tokens.insert("account_id".to_string(), Value::String(aid.clone()));
        }
        json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": Value::Null,
            "tokens": Value::Object(tokens),
            "last_refresh": now_iso
        })
    };
    let bytes = serde_json::to_vec_pretty(&payload).map_err(|e| e.to_string())?;
    atomic_write_bytes(&auth_path, &bytes)?;
    let mut written = vec![auth_path.to_string_lossy().into_owned()];

    let (base_opt, model_opt) = if is_api_key {
        (
            acct.provider_meta.get("api_base_url").map(String::as_str),
            acct.provider_meta.get("model_override").map(String::as_str),
        )
    } else {
        (None, None)
    };
    if let Some(cfg_target) = sync_codex_config_toml_relay(&dir, base_opt, model_opt)? {
        written.push(cfg_target);
    }
    Ok(written)
}

// ==================== 4. Claude Code 多账号引擎（OAuth PKCE + API Key 双模式） ====================

pub const CLAUDE_OAUTH_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
pub const CLAUDE_OAUTH_AUTH_URL: &str = "https://claude.ai/oauth/authorize";
pub const CLAUDE_OAUTH_TOKEN_URL: &str = "https://console.anthropic.com/v1/oauth/token";
pub const CLAUDE_OAUTH_SCOPES: &str = "org:create_api_key user:profile user:inference";
pub const CLAUDE_OAUTH_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
pub const CLAUDE_CODE_USER_AGENT: &str = "claude-code/2.1.0";

pub fn build_claude_oauth_authorize_url(
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> Result<String, String> {
    let mut url = Url::parse(CLAUDE_OAUTH_AUTH_URL).map_err(|e| e.to_string())?;
    url.query_pairs_mut()
        .append_pair("code", "true")
        .append_pair("client_id", CLAUDE_OAUTH_CLIENT_ID)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", CLAUDE_OAUTH_SCOPES)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state);
    Ok(url.to_string())
}

fn parse_claude_oauth_token_response(status: u16, body: &str) -> Result<(OAuthTokenResponse, Option<String>, Option<String>), OAuthError> {
    let val: Value = serde_json::from_str(body)
        .map_err(|_| OAuthError::Protocol(format!("Anthropic OAuth 返回非 JSON (HTTP {status})")))?;
    if !(200..300).contains(&status) {
        let code = val.get("error").and_then(Value::as_str).unwrap_or("oauth_error");
        let desc = val
            .get("error_description")
            .and_then(Value::as_str)
            .unwrap_or("Anthropic OAuth 拒绝了该请求");
        if code.eq_ignore_ascii_case("invalid_grant") {
            return Err(OAuthError::Revoked(format!(
                "Claude Refresh Token 已失效 ({code}: {desc})"
            )));
        }
        return Err(OAuthError::Protocol(format!(
            "Anthropic OAuth 返回 HTTP {status} ({code}): {desc}"
        )));
    }
    let access_token = val
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OAuthError::Protocol("Anthropic OAuth 响应缺少 access_token".to_string()))?
        .to_string();
    let refresh_token = val
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let expires_in = val.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
    let email = val
        .get("account")
        .and_then(|a| a.get("email_address"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let org_uuid = val
        .get("organization")
        .and_then(|o| o.get("uuid"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok((
        OAuthTokenResponse {
            access_token,
            refresh_token,
            id_token: None,
            expires_in,
            token_type: "Bearer".to_string(),
        },
        email,
        org_uuid,
    ))
}

pub async fn exchange_claude_auth_code(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    code: &str,
    state: &str,
    redirect_uri: &str,
    code_verifier: &str,
    endpoint_override: Option<&str>,
) -> Result<(OAuthTokenResponse, Option<String>, Option<String>), OAuthError> {
    let endpoint = endpoint_override.unwrap_or(CLAUDE_OAUTH_TOKEN_URL);
    // Claude Code 回调有时附带 #state 后缀，提取纯 code 部分
    let clean_code = code.split('#').next().unwrap_or(code).trim();
    let payload = json!({
        "grant_type": "authorization_code",
        "client_id": CLAUDE_OAUTH_CLIENT_ID,
        "code": clean_code,
        "state": state,
        "redirect_uri": redirect_uri,
        "code_verifier": code_verifier
    })
    .to_string();
    let (status, body) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        endpoint,
        &[("User-Agent", CLAUDE_CODE_USER_AGENT)],
        Some(("application/json", &payload)),
    )
    .await?;
    parse_claude_oauth_token_response(status, &body)
}

pub async fn refresh_claude_access_token(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    refresh_token: &str,
    endpoint_override: Option<&str>,
) -> Result<(OAuthTokenResponse, Option<String>, Option<String>), OAuthError> {
    let endpoint = endpoint_override.unwrap_or(CLAUDE_OAUTH_TOKEN_URL);
    let payload = json!({
        "grant_type": "refresh_token",
        "client_id": CLAUDE_OAUTH_CLIENT_ID,
        "refresh_token": refresh_token
    })
    .to_string();
    let (status, body) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "POST",
        endpoint,
        &[("User-Agent", CLAUDE_CODE_USER_AGENT)],
        Some(("application/json", &payload)),
    )
    .await?;
    parse_claude_oauth_token_response(status, &body)
}

/// 解析 Anthropic 官方 /api/oauth/usage 响应为统一 AccountQuotaSnapshot（4 规范槽位）
pub fn parse_claude_usage_quota_snapshot(body: &str, now_ts: i64) -> Option<AccountQuotaSnapshot> {
    let val: Value = serde_json::from_str(body).ok()?;
    let mut buckets = Vec::new();

    for (field, key, label, period) in [
        ("five_hour", "claude:5h", "5h 会话", "5h"),
        ("seven_day", "claude:weekly", "7d 全模型", "weekly"),
        ("seven_day_sonnet", "claude:sonnet", "7d Sonnet", "weekly"),
        ("seven_day_opus", "claude:opus", "7d Opus", "weekly"),
    ] {
        let Some(obj) = val.get(field).and_then(Value::as_object) else {
            continue;
        };
        let Some(util) = obj.get("utilization").and_then(Value::as_f64) else {
            continue;
        };
        let used = if util > 0.0 && util <= 1.0 {
            util * 100.0
        } else {
            util
        };
        let rem = (100.0 - used.clamp(0.0, 100.0)).round() as i32;
        let reset_at = obj
            .get("resets_at")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let reset_hint = reset_at
            .as_deref()
            .and_then(|iso| DateTime::parse_from_rfc3339(iso).ok())
            .map(|dt| format_reset_countdown_from_ts(dt.timestamp(), now_ts))
            .or_else(|| if rem >= 100 { Some("满额".to_string()) } else { None });
        buckets.push(AccountQuotaBucket {
            key: key.to_string(),
            label: label.to_string(),
            period: Some(period.to_string()),
            remaining_percent: rem.clamp(0, 100),
            reset_at,
            reset_hint,
            blocked_by_weekly: false,
            tone: tone_for_remaining(rem),
        });
    }

    let weekly_zero = buckets
        .iter()
        .any(|b| b.key == "claude:weekly" && b.remaining_percent <= 0);
    if weekly_zero {
        for b in &mut buckets {
            if b.key == "claude:5h" {
                b.blocked_by_weekly = true;
                b.tone = "critical".to_string();
            }
        }
    }

    if buckets.is_empty() {
        return None;
    }

    let has_opus = buckets.iter().any(|b| b.key == "claude:opus");
    let (plan_tier, plan_label) = if has_opus {
        (Some("MAX".to_string()), Some("Claude Max".to_string()))
    } else {
        (Some("PRO".to_string()), Some("Claude Pro".to_string()))
    };

    Some(AccountQuotaSnapshot {
        plan_tier,
        plan_label,
        subscription_expires_at: None,
        buckets,
        source: "claude_oauth".to_string(),
        fetched_at: Some(Local::now().fixed_offset()),
        error: None,
    })
}

pub async fn fetch_claude_plan_and_quota_checked(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    access_token: &str,
) -> Result<Option<AccountQuotaSnapshot>, OAuthError> {
    if access_token.trim().is_empty() {
        return Ok(None);
    }
    let auth = format!("Bearer {}", access_token.trim());
    let (status, body) = http_json_over_node(
        connector,
        relay,
        landing,
        iso,
        "GET",
        CLAUDE_OAUTH_USAGE_URL,
        &[
            ("Authorization", &auth),
            ("User-Agent", CLAUDE_CODE_USER_AGENT),
            ("anthropic-beta", "oauth-2025-04-20"),
        ],
        None,
    )
    .await?;
    if status == 429 {
        return Err(OAuthError::RateLimited(
            "Claude /api/oauth/usage 限流 (HTTP 429)".to_string(),
        ));
    }
    if !(200..300).contains(&status) {
        return Ok(None);
    }
    Ok(parse_claude_usage_quota_snapshot(&body, Utc::now().timestamp()))
}

pub async fn fetch_claude_plan_and_quota(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    access_token: &str,
) -> Option<AccountQuotaSnapshot> {
    fetch_claude_plan_and_quota_checked(connector, relay, landing, iso, access_token)
        .await
        .ok()
        .flatten()
}

pub fn claude_config_dir(custom_home: Option<&Path>) -> Result<PathBuf, String> {
    if custom_home.is_none() {
        if let Ok(env_dir) = std::env::var("CLAUDE_CONFIG_DIR") {
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed));
            }
        }
    }
    Ok(resolve_home_dir(custom_home)?.join(".claude"))
}

pub fn read_local_claude_credential(
    custom_home: Option<&Path>,
    read_keyring: bool,
) -> Result<Option<LocalPlatformCredential>, String> {
    let dir = claude_config_dir(custom_home)?;

    // 1. 优先读取 macOS Keychain（对标 cockpit-tools）
    #[cfg(target_os = "macos")]
    let raw_cred_json: Option<String> = if read_keyring {
        std::process::Command::new("security")
            .args(["find-generic-password", "-s", "Claude Code-credentials", "-w"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| fs::read_to_string(dir.join(".credentials.json")).ok())
    } else {
        fs::read_to_string(dir.join(".credentials.json")).ok()
    };
    #[cfg(not(target_os = "macos"))]
    let raw_cred_json: Option<String> = {
        let _ = read_keyring;
        fs::read_to_string(dir.join(".credentials.json")).ok()
    };

    // 检查 settings.json 中是否处于 API Key 模式（同时识别 ANTHROPIC_API_KEY 与中转常用 ANTHROPIC_AUTH_TOKEN）
    let settings_path = dir.join("settings.json");
    let settings_val: Option<Value> = fs::read_to_string(&settings_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let env_obj_ref = settings_val.as_ref().and_then(|v| v.get("env"));
    let (env_api_key, claude_auth_env) = if let Some(k) = env_obj_ref
        .and_then(|e| e.get("ANTHROPIC_API_KEY"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        (Some(k.to_string()), "ANTHROPIC_API_KEY")
    } else if let Some(k) = env_obj_ref
        .and_then(|e| e.get("ANTHROPIC_AUTH_TOKEN"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        (Some(k.to_string()), "ANTHROPIC_AUTH_TOKEN")
    } else {
        (None, "ANTHROPIC_API_KEY")
    };
    let env_base_url = env_obj_ref
        .and_then(|e| e.get("ANTHROPIC_BASE_URL"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let env_model = env_obj_ref
        .and_then(|e| e.get("ANTHROPIC_MODEL"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if let Some(key) = env_api_key {
        let suffix: String = key
            .chars()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let mut meta = BTreeMap::new();
        if let Some(url) = env_base_url {
            meta.insert("api_base_url".to_string(), url);
        }
        if let Some(m) = env_model {
            meta.insert("model_override".to_string(), m);
        }
        if claude_auth_env == "ANTHROPIC_AUTH_TOKEN" {
            meta.insert("claude_auth_env".to_string(), "ANTHROPIC_AUTH_TOKEN".to_string());
        }
        return Ok(Some(LocalPlatformCredential {
            platform: PLATFORM_CLAUDE.to_string(),
            auth_mode: "api_key".to_string(),
            email: format!("Claude API Key (…{suffix})"),
            plan_tier: Some("API KEY".to_string()),
            api_key: Some(key),
            provider_meta: meta,
            ..LocalPlatformCredential::default()
        }));
    }

    let Some(raw) = raw_cred_json else {
        // 兜底检查 ~/.claude.json 中的 primaryApiKey（旧版 Claude Code 全局状态片段）
        if let Ok(home) = resolve_home_dir(custom_home) {
            if let Ok(claude_state) = fs::read_to_string(home.join(".claude.json")) {
                if let Ok(sv) = serde_json::from_str::<Value>(&claude_state) {
                    if let Some(key) = sv
                        .get("primaryApiKey")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let suffix: String = key
                            .chars()
                            .rev()
                            .take(4)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect();
                        return Ok(Some(LocalPlatformCredential {
                            platform: PLATFORM_CLAUDE.to_string(),
                            auth_mode: "api_key".to_string(),
                            email: format!("Claude API Key (…{suffix})"),
                            plan_tier: Some("API KEY".to_string()),
                            api_key: Some(key.to_string()),
                            ..LocalPlatformCredential::default()
                        }));
                    }
                }
            }
        }
        return Ok(None);
    };
    let val: Value = serde_json::from_str(&raw)
        .map_err(|_| "解析 ~/.claude/.credentials.json 失败".to_string())?;
    let oauth = val.get("claudeAiOauth").unwrap_or(&val);
    let access_token = oauth
        .get("accessToken")
        .or_else(|| oauth.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let refresh_token = oauth
        .get("refreshToken")
        .or_else(|| oauth.get("refresh_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if access_token.is_none() && refresh_token.is_none() {
        return Ok(None);
    }
    let expires_ms = oauth
        .get("expiresAt")
        .or_else(|| oauth.get("expires_at"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let expiry_ts = if expires_ms > 10_000_000_000 {
        expires_ms / 1000
    } else {
        expires_ms
    };
    let sub_type = oauth
        .get("subscriptionType")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty());

    // 尝试从 ~/.claude.json 读取 oauthAccount.emailAddress（Claude Code 官方缓存路径）
    let mut email = oauth
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if email.is_none() {
        if let Ok(home) = resolve_home_dir(custom_home) {
            if let Ok(claude_state) = fs::read_to_string(home.join(".claude.json")) {
                if let Ok(sv) = serde_json::from_str::<Value>(&claude_state) {
                    email = sv
                        .get("oauthAccount")
                        .and_then(|o| o.get("emailAddress"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                }
            }
        }
    }

    Ok(Some(LocalPlatformCredential {
        platform: PLATFORM_CLAUDE.to_string(),
        auth_mode: "oauth".to_string(),
        email: email.unwrap_or_else(|| "claude-local@anthropic.local".to_string()),
        plan_tier: sub_type,
        access_token,
        refresh_token,
        expiry_timestamp: expiry_ts,
        ..LocalPlatformCredential::default()
    }))
}

/// 原子切换 Claude Code 凭据（OAuth 写 .credentials.json + 清理 settings.json API Key；API Key 写 settings.json env 且严格保留 HTTP_PROXY/HTTPS_PROXY 代理接管项）
pub fn write_local_claude_credential(
    acct: &ManagedAccount,
    custom_home: Option<&Path>,
    write_keyring: bool,
) -> Result<Vec<String>, String> {
    let dir = claude_config_dir(custom_home)?;
    let settings_path = dir.join("settings.json");
    let cred_path = dir.join(".credentials.json");
    let mut targets = Vec::new();

    let mut settings_root: Value = if settings_path.is_file() {
        fs::read_to_string(&settings_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .filter(|v: &Value| v.is_object())
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };

    if acct.auth_mode.eq_ignore_ascii_case("api_key") {
        let key = acct
            .api_key_secret()
            .ok_or_else(|| "该 Claude 账号缺少 API Key".to_string())?;
        let env_obj = settings_root
            .as_object_mut()
            .unwrap()
            .entry("env".to_string())
            .or_insert_with(|| json!({}));
        if !env_obj.is_object() {
            *env_obj = json!({});
        }
        let env_map = env_obj.as_object_mut().unwrap();
        let use_bearer_auth_token = acct
            .provider_meta
            .get("claude_auth_env")
            .is_some_and(|v| v.eq_ignore_ascii_case("ANTHROPIC_AUTH_TOKEN"));
        if use_bearer_auth_token {
            env_map.insert("ANTHROPIC_AUTH_TOKEN".to_string(), Value::String(key));
            env_map.remove("ANTHROPIC_API_KEY");
        } else {
            env_map.insert("ANTHROPIC_API_KEY".to_string(), Value::String(key));
            env_map.remove("ANTHROPIC_AUTH_TOKEN");
        }
        if let Some(base) = acct
            .provider_meta
            .get("api_base_url")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            env_map.insert("ANTHROPIC_BASE_URL".to_string(), Value::String(base.to_string()));
        } else {
            env_map.remove("ANTHROPIC_BASE_URL");
        }
        if let Some(model) = acct
            .provider_meta
            .get("model_override")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            env_map.insert("ANTHROPIC_MODEL".to_string(), Value::String(model.to_string()));
        } else {
            // 切换到未指定模型覆盖的档案时必须清除旧中转残留的 ANTHROPIC_MODEL
            env_map.remove("ANTHROPIC_MODEL");
        }
        let bytes = serde_json::to_vec_pretty(&settings_root).map_err(|e| e.to_string())?;
        atomic_write_bytes(&settings_path, &bytes)?;
        targets.push(settings_path.to_string_lossy().into_owned());
        return Ok(targets);
    }

    // OAuth 模式：写入 .credentials.json（macOS 同步 Keychain），并清理 settings.json 中残留的 API Key 避免覆盖 OAuth 登录态（保留 HTTP_PROXY/HTTPS_PROXY）
    let at = acct
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "该 Claude 账号缺少有效 Access Token，请先检活刷新".to_string())?;
    let mut oauth_obj = serde_json::Map::new();
    oauth_obj.insert("accessToken".to_string(), Value::String(at.to_string()));
    if let Some(rt) = acct.refresh_token.as_deref().filter(|s| !s.trim().is_empty()) {
        oauth_obj.insert("refreshToken".to_string(), Value::String(rt.to_string()));
    }
    if acct.expiry_timestamp > 0 {
        oauth_obj.insert(
            "expiresAt".to_string(),
            Value::Number(serde_json::Number::from(acct.expiry_timestamp * 1000)),
        );
    }
    if let Some(ref tier) = acct.plan_tier {
        oauth_obj.insert(
            "subscriptionType".to_string(),
            Value::String(tier.to_ascii_lowercase()),
        );
    }
    let cred_doc = json!({ "claudeAiOauth": Value::Object(oauth_obj) });
    let cred_bytes = serde_json::to_vec_pretty(&cred_doc).map_err(|e| e.to_string())?;

    #[cfg(target_os = "macos")]
    {
        if write_keyring {
            let user = std::env::var("USER").unwrap_or_else(|_| "claude".to_string());
            let json_str = String::from_utf8_lossy(&cred_bytes).into_owned();
            if crate::agy_accounts::write_macos_keychain_secret(
                "Claude Code-credentials",
                &user,
                &json_str,
            )
            .is_ok()
            {
                targets.push("macOS Keychain (Claude Code-credentials)".to_string());
            } else {
                atomic_write_bytes(&cred_path, &cred_bytes)?;
                targets.push(cred_path.to_string_lossy().into_owned());
            }
        } else {
            atomic_write_bytes(&cred_path, &cred_bytes)?;
            targets.push(cred_path.to_string_lossy().into_owned());
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = write_keyring;
        atomic_write_bytes(&cred_path, &cred_bytes)?;
        targets.push(cred_path.to_string_lossy().into_owned());
    }

    // 清理 settings.json 中可能压制 OAuth 的 API Key 环境变量，严格保留 HTTP_PROXY / HTTPS_PROXY 等接管项
    if let Some(env_map) = settings_root
        .as_object_mut()
        .and_then(|m| m.get_mut("env"))
        .and_then(Value::as_object_mut)
    {
        let removed_any = env_map.remove("ANTHROPIC_API_KEY").is_some()
            | env_map.remove("ANTHROPIC_AUTH_TOKEN").is_some()
            | env_map.remove("ANTHROPIC_BASE_URL").is_some()
            | env_map.remove("ANTHROPIC_MODEL").is_some();
        if removed_any {
            let bytes = serde_json::to_vec_pretty(&settings_root).map_err(|e| e.to_string())?;
            atomic_write_bytes(&settings_path, &bytes)?;
            targets.push(format!("{} (已清理 API Key 冲突)", settings_path.display()));
        }
    }

    Ok(targets)
}

// ==================== 5. Gemini CLI 多账号引擎（~/.gemini/oauth_creds.json + GEMINI_CLI_HOME 隔离） ====================

pub fn gemini_cli_dir(custom_home: Option<&Path>) -> Result<PathBuf, String> {
    if custom_home.is_none() {
        if let Ok(env_dir) = std::env::var("GEMINI_CLI_HOME") {
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed).join(".gemini"));
            }
        }
    }
    Ok(resolve_home_dir(custom_home)?.join(".gemini"))
}

pub fn read_local_gemini_cli_credential(
    custom_home: Option<&Path>,
) -> Result<Option<LocalPlatformCredential>, String> {
    let dir = gemini_cli_dir(custom_home)?;
    let oauth_path = dir.join("oauth_creds.json");
    if oauth_path.is_file() {
        let raw = fs::read_to_string(&oauth_path)
            .map_err(|e| format!("读取 ~/.gemini/oauth_creds.json 失败: {e}"))?;
        let val: Value = serde_json::from_str(&raw)
            .map_err(|_| "解析 ~/.gemini/oauth_creds.json 失败".to_string())?;
        let access_token = val
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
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
        if access_token.is_some() || refresh_token.is_some() {
            let exp_ms = val.get("expiry_date").and_then(Value::as_i64).unwrap_or(0);
            let expiry_ts = if exp_ms > 10_000_000_000 {
                exp_ms / 1000
            } else {
                exp_ms
            };
            let jwt_hint = id_token.as_deref().and_then(decode_jwt_email_unverified);
            let mut email = jwt_hint.as_ref().map(|(e, _)| e.clone());
            let display_name = jwt_hint.and_then(|(_, n)| n);
            if email.is_none() {
                if let Ok(ga) = fs::read_to_string(dir.join("google_accounts.json")) {
                    if let Ok(gv) = serde_json::from_str::<Value>(&ga) {
                        email = gv
                            .get("active")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                    }
                }
            }
            return Ok(Some(LocalPlatformCredential {
                platform: PLATFORM_GEMINI_CLI.to_string(),
                auth_mode: "oauth".to_string(),
                email: email.unwrap_or_else(|| "gemini-local@google.local".to_string()),
                display_name,
                access_token,
                refresh_token,
                id_token,
                expiry_timestamp: expiry_ts,
                ..LocalPlatformCredential::default()
            }));
        }
    }

    // 兜底检查 ~/.gemini/.env 中的 GEMINI_API_KEY、GOOGLE_GEMINI_BASE_URL 与 GEMINI_MODEL
    let env_path = dir.join(".env");
    if env_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&env_path) {
            let mut found_key: Option<String> = None;
            let mut found_base: Option<String> = None;
            let mut found_model: Option<String> = None;
            for line in raw.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("GEMINI_API_KEY=") {
                    let v = rest.trim().trim_matches('"').trim_matches('\'');
                    if !v.is_empty() {
                        found_key = Some(v.to_string());
                    }
                } else if let Some(rest) = t.strip_prefix("GOOGLE_GEMINI_BASE_URL=") {
                    let v = rest.trim().trim_matches('"').trim_matches('\'');
                    if !v.is_empty() {
                        found_base = Some(v.to_string());
                    }
                } else if let Some(rest) = t.strip_prefix("GEMINI_MODEL=") {
                    let v = rest.trim().trim_matches('"').trim_matches('\'');
                    if !v.is_empty() {
                        found_model = Some(v.to_string());
                    }
                }
            }
            if let Some(key) = found_key {
                let suffix: String = key
                    .chars()
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let mut meta = BTreeMap::new();
                if let Some(b) = found_base {
                    meta.insert("api_base_url".to_string(), b);
                }
                if let Some(m) = found_model {
                    meta.insert("model_override".to_string(), m);
                }
                return Ok(Some(LocalPlatformCredential {
                    platform: PLATFORM_GEMINI_CLI.to_string(),
                    auth_mode: "api_key".to_string(),
                    email: format!("Gemini API Key (…{suffix})"),
                    plan_tier: Some("API KEY".to_string()),
                    api_key: Some(key),
                    provider_meta: meta,
                    ..LocalPlatformCredential::default()
                }));
            }
        }
    }

    Ok(None)
}

pub fn write_local_gemini_cli_credential(
    acct: &ManagedAccount,
    custom_home: Option<&Path>,
) -> Result<Vec<String>, String> {
    let dir = gemini_cli_dir(custom_home)?;
    write_gemini_cli_credential_into_dir(acct, &dir)
}

/// 为 Gemini CLI 准备独立 GEMINI_CLI_HOME 隔离目录（不覆盖全局 ~/.gemini）
pub fn prepare_isolated_gemini_cli_home(
    acct: &ManagedAccount,
    hub_data_dir: &Path,
) -> Result<PathBuf, String> {
    let safe_id: String = acct
        .id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let profile_home = hub_data_dir
        .join("profiles")
        .join("gemini-cli")
        .join(if safe_id.is_empty() { "default" } else { &safe_id });
    let gemini_dir = profile_home.join(".gemini");
    write_gemini_cli_credential_into_dir(acct, &gemini_dir)?;
    Ok(profile_home)
}

fn sync_gemini_cli_settings_auth_type(gemini_dir: &Path, target_type: &str) {
    let settings_path = gemini_dir.join("settings.json");
    if !settings_path.is_file() {
        return;
    }
    let Ok(raw) = fs::read_to_string(&settings_path) else {
        return;
    };
    let Ok(mut root) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    let mut changed = false;
    if let Some(obj) = root.as_object_mut() {
        if obj.contains_key("selectedAuthType") {
            obj.insert(
                "selectedAuthType".to_string(),
                Value::String(target_type.to_string()),
            );
            changed = true;
        }
        if let Some(auth) = obj
            .get_mut("security")
            .and_then(Value::as_object_mut)
            .and_then(|s| s.get_mut("auth"))
            .and_then(Value::as_object_mut)
        {
            if auth.contains_key("selectedType") {
                auth.insert(
                    "selectedType".to_string(),
                    Value::String(target_type.to_string()),
                );
                changed = true;
            }
        }
    }
    if changed {
        if let Ok(bytes) = serde_json::to_vec_pretty(&root) {
            let _ = atomic_write_bytes(&settings_path, &bytes);
        }
    }
}

fn write_gemini_cli_credential_into_dir(
    acct: &ManagedAccount,
    gemini_dir: &Path,
) -> Result<Vec<String>, String> {
    let env_path = gemini_dir.join(".env");
    let oauth_path = gemini_dir.join("oauth_creds.json");

    if acct.auth_mode.eq_ignore_ascii_case("api_key") {
        let key = acct
            .api_key_secret()
            .ok_or_else(|| "该 Gemini CLI 账号缺少 API Key".to_string())?;
        let existing = fs::read_to_string(&env_path).unwrap_or_default();
        let mut lines: Vec<String> = existing
            .lines()
            .filter(|l| {
                let s = l.trim_start();
                !s.starts_with("GEMINI_API_KEY=")
                    && !s.starts_with("GOOGLE_GEMINI_BASE_URL=")
                    && !s.starts_with("GEMINI_MODEL=")
            })
            .map(str::to_string)
            .collect();
        lines.push(format!("GEMINI_API_KEY={}", key.trim()));
        if let Some(base) = acct
            .provider_meta
            .get("api_base_url")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            lines.push(format!("GOOGLE_GEMINI_BASE_URL={base}"));
        }
        if let Some(model) = acct
            .provider_meta
            .get("model_override")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            lines.push(format!("GEMINI_MODEL={model}"));
        }
        let content = lines.join("\n") + "\n";
        atomic_write_bytes(&env_path, content.as_bytes())?;
        // 切至 API Key 模式时清理同目录旧 oauth_creds.json 避免 OAuth 抢占优先级，并同步 settings.json 认证类型
        if oauth_path.is_file() {
            let _ = fs::remove_file(&oauth_path);
        }
        sync_gemini_cli_settings_auth_type(gemini_dir, "gemini-api-key");
        return Ok(vec![env_path.to_string_lossy().into_owned()]);
    }

    let at = acct
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "该 Gemini CLI 账号缺少有效 Access Token，请先检活刷新".to_string())?;
    let mut obj = serde_json::Map::new();
    obj.insert("access_token".to_string(), Value::String(at.to_string()));
    if let Some(rt) = acct.refresh_token.as_deref().filter(|s| !s.trim().is_empty()) {
        obj.insert("refresh_token".to_string(), Value::String(rt.to_string()));
    }
    if let Some(idt) = acct.id_token.as_deref().filter(|s| !s.trim().is_empty()) {
        obj.insert("id_token".to_string(), Value::String(idt.to_string()));
    }
    obj.insert("token_type".to_string(), Value::String("Bearer".to_string()));
    if acct.expiry_timestamp > 0 {
        obj.insert(
            "expiry_date".to_string(),
            Value::Number(serde_json::Number::from(acct.expiry_timestamp * 1000)),
        );
    }
    let bytes = serde_json::to_vec_pretty(&Value::Object(obj)).map_err(|e| e.to_string())?;
    atomic_write_bytes(&oauth_path, &bytes)?;

    let accounts_path = gemini_dir.join("google_accounts.json");
    if !acct.email.trim().is_empty() {
        let ga = json!({ "active": acct.email, "old": [] });
        let _ = atomic_write_bytes(
            &accounts_path,
            &serde_json::to_vec_pretty(&ga).unwrap_or_default(),
        );
    }

    // 切回 Google OAuth 模式时，清理 .env 中残留的 API Key 与自定义中转变量防冲突串号
    let mut targets = vec![oauth_path.to_string_lossy().into_owned()];
    if env_path.is_file() {
        if let Ok(existing) = fs::read_to_string(&env_path) {
            let kept: Vec<&str> = existing
                .lines()
                .filter(|l| {
                    let s = l.trim_start();
                    !s.starts_with("GEMINI_API_KEY=")
                        && !s.starts_with("GOOGLE_GEMINI_BASE_URL=")
                        && !s.starts_with("GEMINI_MODEL=")
                })
                .collect();
            if kept.len() != existing.lines().count() {
                let cleaned = if kept.iter().all(|l| l.trim().is_empty()) {
                    String::new()
                } else {
                    kept.join("\n") + "\n"
                };
                if cleaned.is_empty() {
                    let _ = fs::remove_file(&env_path);
                } else {
                    let _ = atomic_write_bytes(&env_path, cleaned.as_bytes());
                }
                targets.push(format!("{} (已清理 API Key 冲突)", env_path.display()));
            }
        }
    }
    sync_gemini_cli_settings_auth_type(gemini_dir, "oauth-personal");
    Ok(targets)
}

/// 严格校验自定义 API Base URL 合法性（强制 http/https、合法 Host、禁止嵌入凭据与控制字符）
pub fn validate_custom_api_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("自定义 Base URL 不能为空".to_string());
    }
    if trimmed.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err("自定义 Base URL 不能包含换行或控制字符".to_string());
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| "自定义 Base URL 格式无效，请输入完整的 http:// 或 https:// 地址".to_string())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("自定义 Base URL 必须以 http:// 或 https:// 开头".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("自定义 Base URL 不允许嵌入用户名或密码凭据".to_string());
    }
    if parsed.host_str().is_none_or(|h| h.trim().is_empty()) {
        return Err("自定义 Base URL 缺少有效主机名或 IP".to_string());
    }
    Ok(trimmed.trim_end_matches('/').to_string())
}

/// 若自定义 API Base URL 指向本机回环或 RFC1918 局域网私有地址，返回其精确 Host 供 NO_PROXY 放行与内网直连探活
pub fn is_local_or_private_api_base_url(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    let host = parsed.host_str()?.trim();
    let clean = host.trim_matches(|c| c == '[' || c == ']');
    if clean.eq_ignore_ascii_case("localhost")
        || clean.to_ascii_lowercase().ends_with(".local")
        || clean
            .parse::<std::net::IpAddr>()
            .ok()
            .is_some_and(aph_net::is_private_or_loopback)
    {
        return Some(clean.to_string());
    }
    None
}

/// 自定义 API Key / 中转端点真实连通性探针结果
#[derive(Debug, Clone)]
pub struct ApiKeyProbeOutcome {
    pub ok: bool,
    pub revoked: bool,
    pub latency_ms: i32,
    pub detail: String,
    pub model_count: Option<usize>,
}

/// 经账号绑定出口（内网/本机中转自动直连）对自定义 API Key / 中转站发起轻量真实连通与鉴权探针
pub async fn probe_api_key_endpoint(
    connector: &UpstreamConnector,
    relay: Option<&ProxyNode>,
    landing: &ProxyNode,
    iso: &IsolationSettings,
    platform: &str,
    api_key: &str,
    meta: &BTreeMap<String, String>,
) -> Result<ApiKeyProbeOutcome, OAuthError> {
    let default_base = match platform {
        PLATFORM_CLAUDE => "https://api.anthropic.com",
        PLATFORM_GEMINI_CLI => "https://generativelanguage.googleapis.com",
        PLATFORM_CODEX => "https://api.openai.com/v1",
        p => crate::phase4_accounts::find_cli_api_key_spec(p)
            .map(|s| s.default_base_url)
            .unwrap_or("https://api.openai.com/v1"),
    };
    let raw_base = meta
        .get("api_base_url")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_base);
    let base = validate_custom_api_base_url(raw_base).map_err(OAuthError::Protocol)?;
    let is_local_private = is_local_or_private_api_base_url(&base).is_some();

    let (probe_url, headers): (String, Vec<(String, String)>) = if platform == PLATFORM_CLAUDE
        || (platform == crate::phase4_accounts::PLATFORM_MINIMAX_CODE
            && base.to_ascii_lowercase().contains("anthropic"))
    {
        let url = if base.ends_with("/v1") {
            format!("{base}/models")
        } else {
            format!("{base}/v1/models")
        };
        let use_bearer = meta
            .get("claude_auth_env")
            .is_some_and(|v| v.eq_ignore_ascii_case("ANTHROPIC_AUTH_TOKEN"));
        let mut h = vec![("anthropic-version".to_string(), "2023-06-01".to_string())];
        if use_bearer {
            h.push(("Authorization".to_string(), format!("Bearer {}", api_key.trim())));
        } else {
            h.push(("x-api-key".to_string(), api_key.trim().to_string()));
        }
        (url, h)
    } else if platform == PLATFORM_GEMINI_CLI {
        let url = if base.contains("/v1beta") || base.contains("/v1") {
            format!("{base}/models?pageSize=1")
        } else {
            format!("{base}/v1beta/models?pageSize=1")
        };
        (
            url,
            vec![("x-goog-api-key".to_string(), api_key.trim().to_string())],
        )
    } else {
        let parsed_b = Url::parse(&base).map_err(|e| OAuthError::Protocol(e.to_string()))?;
        let url = if parsed_b.path().is_empty() || parsed_b.path() == "/" {
            format!("{base}/v1/models")
        } else if base.ends_with("/models") {
            base.clone()
        } else {
            format!("{base}/models")
        };
        (
            url,
            vec![("Authorization".to_string(), format!("Bearer {}", api_key.trim()))],
        )
    };

    let header_refs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let sw = std::time::Instant::now();
    let (status, body) = crate::agy_accounts::http_probe_custom_relay_endpoint(
        connector,
        relay,
        landing,
        iso,
        &probe_url,
        &header_refs,
        if relay.is_some() { 14 } else { 10 },
        is_local_private,
    )
    .await?;
    let latency_ms = sw.elapsed().as_millis().max(1) as i32;

    if (200..300).contains(&status) {
        let model_count = serde_json::from_str::<Value>(&body).ok().and_then(|v| {
            v.get("data")
                .or_else(|| v.get("models"))
                .and_then(Value::as_array)
                .map(|a| a.len())
        });
        let detail = match model_count {
            Some(cnt) => format!("中转连通且鉴权通过（{latency_ms} ms · 可见 {cnt} 个模型）"),
            None => format!("中转连通且鉴权通过（{latency_ms} ms）"),
        };
        return Ok(ApiKeyProbeOutcome {
            ok: true,
            revoked: false,
            latency_ms,
            detail,
            model_count,
        });
    }
    if status == 401 || status == 403 {
        return Ok(ApiKeyProbeOutcome {
            ok: false,
            revoked: true,
            latency_ms,
            detail: format!("API Key 鉴权被中转端点拒绝 (HTTP {status})，请检查密钥或鉴权头模式"),
            model_count: None,
        });
    }
    if status == 429 {
        return Err(OAuthError::RateLimited(format!(
            "中转端点返回限流 (HTTP 429 · {latency_ms} ms)"
        )));
    }
    if status == 404 || status == 405 {
        return Ok(ApiKeyProbeOutcome {
            ok: true,
            revoked: false,
            latency_ms,
            detail: format!("中转网关可达（{latency_ms} ms · 端点未暴露 /models 列表，HTTP {status}）"),
            model_count: None,
        });
    }
    Err(OAuthError::Network(format!(
        "中转端点异常响应 (HTTP {status} · {latency_ms} ms)"
    )))
}

// ==================== 6. 通用多平台导入解析器（auth.json / .credentials.json / API Key / 分隔行） ====================

pub fn parse_platform_import_batch(platform: &str, raw_text: &str) -> Vec<PlatformImportItem> {
    let trimmed = raw_text.trim().trim_start_matches('\u{FEFF}').trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let norm_p = normalize_platform_id(platform).unwrap_or(PLATFORM_CODEX);

    // 1. 尝试整段 JSON（支持 auth.json / .credentials.json / oauth_creds.json / cockpit-tools / credentials 数组）
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            let arr = if let Some(a) = val.as_array() {
                a.clone()
            } else if let Some(a) = val.get("accounts").and_then(Value::as_array) {
                a.clone()
            } else {
                vec![val]
            };
            let mut out = Vec::with_capacity(arr.len());
            for (i, item) in arr.into_iter().enumerate() {
                out.push(parse_platform_json_item(norm_p, i + 1, &item));
            }
            return out;
        }
    }

    // 2. 逐行解析（支持 API Key / Refresh Token / email----password----2fa----rt）
    let mut out = Vec::new();
    for (idx, raw_line) in raw_text.lines().enumerate() {
        let line = raw_line.trim().trim_start_matches('\u{FEFF}').trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let line_no = idx + 1;
        // Windsurf `sk-ws-...` 单行凭据（OAuth/官方 API Key 模式）
        if norm_p == PLATFORM_WINDSURF && line.starts_with("sk-ws-") {
            let tail = crate::phase4_accounts::mask_secret_tail(line);
            let mut extra_secrets = BTreeMap::new();
            extra_secrets.insert("windsurf_api_key".to_string(), line.to_string());
            out.push(PlatformImportItem {
                line_number: line_no,
                email: Some(format!("windsurf-{tail}@windsurf.local")),
                auth_mode: "oauth".to_string(),
                refresh_token: Some(line.to_string()),
                access_token: Some(line.to_string()),
                extra_secrets,
                valid: true,
                ..PlatformImportItem::default()
            });
            continue;
        }

        // Zed `user_id|access_token` 或 `user_id----access_token` 单行凭据
        if norm_p == PLATFORM_ZED && (line.contains('|') || line.contains("----")) {
            let parts: Vec<&str> = if line.contains("----") {
                line.split("----").map(str::trim).filter(|s| !s.is_empty()).collect()
            } else {
                line.split('|').map(str::trim).filter(|s| !s.is_empty()).collect()
            };
            if parts.len() >= 2
                && !parts[0].contains('@')
                && parts[0].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                && parts[1].len() >= 12
            {
                let mut meta = BTreeMap::new();
                meta.insert("zed_user_id".to_string(), parts[0].to_string());
                out.push(PlatformImportItem {
                    line_number: line_no,
                    email: Some(format!("zed-{}", parts[0])),
                    auth_mode: "oauth".to_string(),
                    access_token: Some(parts[1].to_string()),
                    label: parts.get(2).map(|s| (*s).to_string()),
                    provider_meta: meta,
                    valid: true,
                    ..PlatformImportItem::default()
                });
                continue;
            }
        }

        // 检测 API Key（sk-ant-... / sk-... / AIza...）或 base_url|key
        if line.starts_with("sk-") || line.starts_with("AIza") {
            let suffix: String = line
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            out.push(PlatformImportItem {
                line_number: line_no,
                email: Some(format!("{} API Key (…{suffix})", platform_display_name(norm_p))),
                auth_mode: "api_key".to_string(),
                api_key: Some(line.to_string()),
                valid: true,
                ..PlatformImportItem::default()
            });
            continue;
        }

        // 支持 GitHub Copilot gho_ / ghu_ / github_pat_ 或 Cursor eyJ JWT 单行导入
        if norm_p == PLATFORM_COPILOT
            && (line.starts_with("gho_") || line.starts_with("ghu_") || line.starts_with("github_pat_"))
        {
            out.push(PlatformImportItem {
                line_number: line_no,
                auth_mode: "device_code".to_string(),
                refresh_token: Some(line.to_string()),
                access_token: Some(line.to_string()),
                valid: true,
                ..PlatformImportItem::default()
            });
            continue;
        }
        if norm_p == PLATFORM_CURSOR && line.starts_with("eyJ") && line.matches('.').count() == 2 {
            let claims = decode_jwt_payload_unverified(line);
            let email = claims
                .as_ref()
                .and_then(|c| c.get("email").and_then(Value::as_str))
                .map(str::to_string);
            let mut meta = BTreeMap::new();
            if let Some(sub) = claims
                .as_ref()
                .and_then(|c| c.get("sub").and_then(Value::as_str))
            {
                meta.insert("auth_id".to_string(), sub.to_string());
            }
            out.push(PlatformImportItem {
                line_number: line_no,
                email,
                auth_mode: "oauth".to_string(),
                access_token: Some(line.to_string()),
                provider_meta: meta,
                valid: true,
                ..PlatformImportItem::default()
            });
            continue;
        }

        // 支持 Phase 4 通用 CLI API Key 平台单行 / 分隔符导入：名称|BaseURL|API_KEY 或 BaseURL|API_KEY 或纯 Key
        if crate::phase4_accounts::is_generic_cli_api_key_platform(norm_p) {
            let parts: Vec<&str> = if line.contains('|') {
                line.split('|').map(str::trim).filter(|s| !s.is_empty()).collect()
            } else if line.contains("----") {
                line.split("----").map(str::trim).filter(|s| !s.is_empty()).collect()
            } else {
                vec![line]
            };
            let mut name_opt: Option<String> = None;
            let mut base_opt: Option<String> = None;
            let mut key_opt: Option<String> = None;
            for p in &parts {
                if p.starts_with("http://") || p.starts_with("https://") {
                    base_opt = Some((*p).to_string());
                } else if parts.len() == 1 || p.starts_with("sk-") || p.starts_with("xai-") || p.starts_with("ms-") || p.starts_with("AIza") || (p.len() >= 16 && !p.contains(' ')) {
                    if key_opt.is_none() {
                        key_opt = Some((*p).to_string());
                    } else if name_opt.is_none() {
                        name_opt = Some((*p).to_string());
                    }
                } else if name_opt.is_none() {
                    name_opt = Some((*p).to_string());
                }
            }
            if let Some(k) = key_opt.filter(|s| s.len() >= 8) {
                let tail = crate::phase4_accounts::mask_secret_tail(&k);
                out.push(PlatformImportItem {
                    line_number: line_no,
                    email: Some(name_opt.clone().unwrap_or_else(|| format!("{} API Key ({tail})", platform_display_name(norm_p)))),
                    auth_mode: "api_key".to_string(),
                    api_key: Some(k),
                    api_base_url: base_opt,
                    label: name_opt,
                    valid: true,
                    ..PlatformImportItem::default()
                });
                continue;
            }
        }

        // 支持分隔符行：email----password----2fa----rt 或 rt_...
        let parts: Vec<&str> = if line.contains("----") {
            line.split("----").map(str::trim).collect()
        } else if line.contains('|') {
            line.split('|').map(str::trim).collect()
        } else {
            vec![line]
        };

        let mut email = None;
        let mut recovery_email = None;
        let mut rt = None;
        let mut at = None;
        let mut api_key = None;
        let mut api_base_url = None;
        let mut password = None;
        let mut totp = None;
        let mut extra_secrets = BTreeMap::new();
        let mut meta = BTreeMap::new();

        for p in &parts {
            if p.is_empty() {
                continue;
            }
            if p.starts_with("http://") || p.starts_with("https://") {
                api_base_url = Some((*p).to_string());
            } else if norm_p == PLATFORM_WINDSURF && p.starts_with("sk-ws-") {
                at = Some((*p).to_string());
                rt = Some((*p).to_string());
                extra_secrets.insert("windsurf_api_key".to_string(), (*p).to_string());
            } else if norm_p == PLATFORM_COPILOT
                && (p.starts_with("gho_") || p.starts_with("ghu_") || p.starts_with("github_pat_"))
            {
                at = Some((*p).to_string());
                rt = Some((*p).to_string());
            } else if norm_p == PLATFORM_CURSOR && p.starts_with("eyJ") && p.matches('.').count() == 2 {
                at = Some((*p).to_string());
                if let Some(claims) = decode_jwt_payload_unverified(p) {
                    if email.is_none() {
                        email = claims
                            .get("email")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                    }
                    if let Some(sub) = claims.get("sub").and_then(Value::as_str) {
                        meta.insert("auth_id".to_string(), sub.to_string());
                    }
                }
            } else if p.starts_with("sk-") || p.starts_with("AIza") {
                api_key = Some((*p).to_string());
            } else if p.starts_with("rt_")
                || p.starts_with("rt.")
                || p.starts_with("1//")
                || p.starts_with("sk-ant-ort")
                || (p.len() >= 36 && !p.contains('@') && !p.contains(' '))
            {
                if matches!(norm_p, PLATFORM_CURSOR | PLATFORM_TRAE) {
                    at = Some((*p).to_string());
                } else if matches!(norm_p, PLATFORM_COPILOT | PLATFORM_WINDSURF) {
                    at = Some((*p).to_string());
                    rt = Some((*p).to_string());
                } else {
                    rt = Some((*p).to_string());
                }
            } else if p.contains('@') && p.contains('.') && email.is_none() {
                email = Some((*p).to_string());
            } else if p.contains('@') && p.contains('.') && recovery_email.is_none() {
                recovery_email = Some((*p).to_string());
            } else if totp.is_none() && normalize_totp_secret(p).is_ok() && p.len() >= 16 {
                totp = normalize_totp_secret(p).ok();
            } else if password.is_none() && email.is_some() {
                password = Some((*p).to_string());
            }
        }

        if let Some(k) = api_key {
            let suffix: String = k
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            out.push(PlatformImportItem {
                line_number: line_no,
                email: email.or_else(|| Some(format!("{} API Key (…{suffix})", platform_display_name(norm_p)))),
                auth_mode: "api_key".to_string(),
                api_key: Some(k),
                api_base_url,
                account_password: password,
                recovery_email,
                totp_secret: totp,
                provider_meta: meta,
                extra_secrets,
                valid: true,
                ..PlatformImportItem::default()
            });
        } else if rt.is_some() || at.is_some() {
            let auth_mode = if norm_p == PLATFORM_COPILOT {
                "device_code".to_string()
            } else {
                "oauth".to_string()
            };
            if norm_p == PLATFORM_COPILOT {
                if let Some(ref em) = email {
                    meta.entry("github_login".to_string())
                        .or_insert_with(|| em.trim_end_matches("@github.com").to_string());
                }
            }
            out.push(PlatformImportItem {
                line_number: line_no,
                email,
                auth_mode,
                refresh_token: rt,
                access_token: at,
                account_password: password,
                recovery_email,
                totp_secret: totp,
                provider_meta: meta,
                extra_secrets,
                valid: true,
                ..PlatformImportItem::default()
            });
        } else {
            out.push(PlatformImportItem {
                line_number: line_no,
                email,
                auth_mode: "oauth".to_string(),
                valid: false,
                error: Some("未识别到有效的 Refresh Token 或 API Key".to_string()),
                ..PlatformImportItem::default()
            });
        }
    }
    out
}

pub(crate) fn parse_expiry_timestamp_value(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        if n <= 0 {
            return None;
        }
        return Some(if n > 10_000_000_000 { n / 1000 } else { n });
    }
    if let Some(n) = v.as_u64() {
        let n_i64 = i64::try_from(n).ok()?;
        if n_i64 <= 0 {
            return None;
        }
        return Some(if n_i64 > 10_000_000_000 {
            n_i64 / 1000
        } else {
            n_i64
        });
    }
    let s = v.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        if n <= 0 {
            return None;
        }
        return Some(if n > 10_000_000_000 { n / 1000 } else { n });
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp())
        .filter(|ts| *ts > 0)
}

pub(crate) fn decode_jwt_exp_unverified(jwt: &str) -> Option<i64> {
    decode_jwt_payload_unverified(jwt)
        .and_then(|val| val.get("exp").and_then(parse_expiry_timestamp_value))
}

fn looks_like_email_address(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.contains(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
}

fn normalize_import_auth_mode(
    raw_mode: Option<&str>,
    raw_type: Option<&str>,
    platform: &str,
    rt: Option<&str>,
    at: Option<&str>,
    api_key: Option<&str>,
    extra_secrets: &BTreeMap<String, String>,
) -> String {
    let has_oauth_token =
        rt.is_some() || at.is_some() || extra_secrets.contains_key("windsurf_api_key");
    for candidate in [raw_mode, raw_type].into_iter().flatten() {
        let low = candidate.trim().to_ascii_lowercase();
        match low.as_str() {
            "api_key" | "apikey" | "api-key" => {
                if api_key.is_some() || !has_oauth_token {
                    return "api_key".to_string();
                }
            }
            "device_code" | "device-code" => {
                if has_oauth_token {
                    return "device_code".to_string();
                }
            }
            "oauth" | "chatgpt" | "setup-token" | "setup_token" => {
                if has_oauth_token {
                    return if platform == PLATFORM_COPILOT {
                        "device_code".to_string()
                    } else {
                        "oauth".to_string()
                    };
                }
            }
            _ => {}
        }
    }
    if !has_oauth_token && api_key.is_some() {
        "api_key".to_string()
    } else if platform == PLATFORM_COPILOT {
        "device_code".to_string()
    } else {
        "oauth".to_string()
    }
}

fn parse_platform_json_item(platform: &str, line_number: usize, item: &Value) -> PlatformImportItem {
    parse_platform_json_item_inner(platform, line_number, item, true)
}

pub(crate) fn parse_platform_json_item_inner(
    platform: &str,
    line_number: usize,
    item: &Value,
    enforce_platform_match: bool,
) -> PlatformImportItem {
    // 兼容 GitHub Copilot hosts.json / apps.json 结构：{ "github.com": { "user": "...", "oauth_token": "ghu_..." } }
    if platform == PLATFORM_COPILOT {
        if let Some(obj) = item.as_object() {
            for (k, v) in obj {
                if let Some(tok) = v
                    .get("oauth_token")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let user = v
                        .get("user")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let mut m = BTreeMap::new();
                    if let Some(ref u) = user {
                        m.insert("github_login".to_string(), u.clone());
                    }
                    m.insert("github_host".to_string(), k.clone());
                    return PlatformImportItem {
                        line_number,
                        email: user.map(|u| if u.contains('@') { u } else { format!("{u}@github.com") }),
                        auth_mode: "device_code".to_string(),
                        refresh_token: Some(tok.to_string()),
                        access_token: Some(tok.to_string()),
                        provider_meta: m,
                        valid: true,
                        ..PlatformImportItem::default()
                    };
                }
            }
        }
    }

    let cred_containers: Vec<&Value> = ["credentials", "tokens", "claudeAiOauth", "token"]
        .into_iter()
        .filter_map(|k| item.get(k).filter(|v| v.is_object()))
        .collect();
    let extra_obj = item.get("extra").filter(|v| v.is_object());
    let env_obj = item.get("env").filter(|v| v.is_object());

    let get_env_field = |names: &[&str]| -> Option<String> {
        for n in names {
            if let Some(s) = env_obj
                .and_then(|o| o.get(*n))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_string());
            }
        }
        None
    };

    let get_field = |names: &[&str]| -> Option<String> {
        for n in names {
            if let Some(s) = item
                .get(*n)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_string());
            }
            for container in &cred_containers {
                if let Some(s) = container
                    .get(*n)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(s.to_string());
                }
            }
        }
        None
    };

    // extra 仅用于非敏感元信息兜底（如 email、Codex workspace_id），不读取任何凭据字段
    let get_meta_field = |names: &[&str]| -> Option<String> {
        if let Some(v) = get_field(names) {
            return Some(v);
        }
        for n in names {
            if let Some(s) = extra_obj
                .and_then(|o| o.get(*n))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_string());
            }
        }
        None
    };

    let get_expiry = || -> Option<i64> {
        let keys = [
            "expires_at",
            "expiresAt",
            "expiry_date",
            "expiryDate",
            "expiry_timestamp",
            "expiryTimestamp",
            "expiry",
        ];
        for k in keys {
            if let Some(ts) = item.get(k).and_then(parse_expiry_timestamp_value) {
                return Some(ts);
            }
            for container in &cred_containers {
                if let Some(ts) = container.get(k).and_then(parse_expiry_timestamp_value) {
                    return Some(ts);
                }
            }
        }
        None
    };

    // 单平台导入模式下，若条目显式声明了 platform 且与当前页签不一致，直接拦截避免串平台污染
    if enforce_platform_match {
        if let Some(raw_plat) = item
            .get("platform")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            match normalize_platform_id(raw_plat) {
                Some(resolved) if resolved != platform => {
                    let hint_email = get_meta_field(&["email", "emailAddress", "name"]);
                    return PlatformImportItem {
                        line_number,
                        email: hint_email,
                        auth_mode: "oauth".to_string(),
                        valid: false,
                        error: Some(format!(
                            "该条目属于 {} 平台，与当前导入平台 {} 不一致",
                            platform_display_name(resolved),
                            platform_display_name(platform)
                        )),
                        ..PlatformImportItem::default()
                    };
                }
                None => {
                    let hint_email = get_meta_field(&["email", "emailAddress", "name"]);
                    return PlatformImportItem {
                        line_number,
                        email: hint_email,
                        auth_mode: "oauth".to_string(),
                        valid: false,
                        error: Some(format!("不支持的目标平台标识: {raw_plat}")),
                        ..PlatformImportItem::default()
                    };
                }
                Some(_) => {}
            }
        }
    }

    let rt = get_field(&["refresh_token", "refreshToken", "oauth_token", "github_token"]);
    let mut at = get_field(&[
        "access_token",
        "accessToken",
        "oauth_token",
        "github_token",
        "cursorAuth/accessToken",
        "token",
    ]);
    let idt = get_field(&["id_token", "idToken"]);
    let mut api_key_from_auth_token = false;
    let api_key = get_field(&[
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "GEMINI_API_KEY",
        "primaryApiKey",
        "primary_api_key",
        "api_key",
        "apiKey",
    ])
    .or_else(|| get_env_field(&["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GEMINI_API_KEY"]))
    .or_else(|| {
        let tok = get_field(&["ANTHROPIC_AUTH_TOKEN"])
            .or_else(|| get_env_field(&["ANTHROPIC_AUTH_TOKEN"]));
        if tok.is_some() {
            api_key_from_auth_token = true;
        }
        tok
    });
    let api_base_url = get_field(&[
        "api_base_url",
        "apiBaseUrl",
        "ANTHROPIC_BASE_URL",
        "GOOGLE_GEMINI_BASE_URL",
        "OPENAI_BASE_URL",
        "baseUrl",
        "base_url",
    ])
    .or_else(|| {
        get_env_field(&[
            "ANTHROPIC_BASE_URL",
            "GOOGLE_GEMINI_BASE_URL",
            "OPENAI_BASE_URL",
        ])
    });
    let mut email = get_meta_field(&[
        "email",
        "emailAddress",
        "cursorAuth/cachedEmail",
        "user",
        "github_login",
        "login",
        "username",
        "nickname",
    ]);
    let explicit_label = get_field(&["label", "note", "remark"]);
    let raw_name = get_field(&["name"]);
    let mut display_name = get_field(&["display_name", "displayName"]);
    let mut plan_tier = get_field(&["plan_tier", "planTier", "plan_type", "planType"])
        .map(|s| s.to_ascii_uppercase());
    let mut expiry_timestamp = get_expiry().unwrap_or(0);
    let password = get_field(&["password", "account_password"]);
    let recovery = get_field(&["recovery_email", "recoveryEmail"]);
    let totp = get_field(&["two_factor_secret", "totp_secret", "totpSecret", "2fa"])
        .and_then(|s| normalize_totp_secret(&s).ok());
    let mut meta = BTreeMap::new();
    if let Some(model) = get_field(&[
        "model_override",
        "modelOverride",
        "ANTHROPIC_MODEL",
        "GEMINI_MODEL",
    ])
    .or_else(|| get_env_field(&["ANTHROPIC_MODEL", "GEMINI_MODEL"]))
    {
        meta.insert("model_override".to_string(), model);
    }
    if api_key_from_auth_token && platform == PLATFORM_CLAUDE {
        meta.insert(
            "claude_auth_env".to_string(),
            "ANTHROPIC_AUTH_TOKEN".to_string(),
        );
    }
    if let Some(aid) = get_field(&["account_id", "chatgpt_account_id", "chatgptAccountId"])
        .or_else(|| {
            if platform == PLATFORM_CODEX {
                get_meta_field(&["workspace_id", "workspaceId"])
            } else {
                None
            }
        })
    {
        meta.insert("chatgpt_account_id".to_string(), aid);
    }
    if let Some(aid) = get_field(&["auth_id", "authId", "cursorAuth/authId"]) {
        meta.insert("auth_id".to_string(), aid);
    }
    if let Some(reg) = get_field(&["region", "idc_region", "idcRegion"]) {
        meta.insert("idc_region".to_string(), reg.clone());
        if matches!(platform, PLATFORM_TRAE | PLATFORM_CODEBUDDY) {
            meta.insert("region_edition".to_string(), reg);
        }
    }
    if let Some(re) = get_field(&["region_edition", "regionEdition", "storeRegion", "loginRegion"]) {
        meta.insert("region_edition".to_string(), re);
    }
    if let Some(su) = get_field(&["startUrl", "start_url"]) {
        meta.insert("start_url".to_string(), su);
    }
    let mut extra_secrets = BTreeMap::new();
    if let Some(ch) = get_field(&["clientIdHash", "client_id_hash"]) {
        if crate::phase2_accounts::is_valid_kiro_client_id_hash(&ch) {
            meta.insert("client_id_hash".to_string(), ch);
        }
    }
    if let Some(kcid) = get_field(&["kiro_client_id", "clientId", "client_id"]) {
        if platform == PLATFORM_KIRO {
            extra_secrets.insert("kiro_client_id".to_string(), kcid);
        }
    }
    if let Some(kcsec) = get_field(&["kiro_client_secret", "clientSecret", "client_secret"]) {
        if platform == PLATFORM_KIRO {
            extra_secrets.insert("kiro_client_secret".to_string(), kcsec);
        }
    }
    if let Some(am) = get_field(&["authMethod", "auth_method"]) {
        meta.insert("auth_method".to_string(), am);
    }
    if let Some(pa) = get_field(&["profileArn", "profile_arn"]) {
        meta.insert("profile_arn".to_string(), pa);
    }
    if let Some(ws_url) = get_field(&["apiServerUrl", "api_server_url"]) {
        if crate::phase3_accounts::is_allowed_https_host_suffix(
            &ws_url,
            crate::phase3_accounts::WINDSURF_ALLOWED_HOSTS,
        ) {
            meta.insert("api_server_url".to_string(), ws_url);
        }
    }
    if let Some(uid) = get_field(&["user_id", "userId", "zed_user_id", "uid"]) {
        if platform == PLATFORM_ZED {
            meta.insert("zed_user_id".to_string(), uid.clone());
            if email.is_none() {
                email = Some(format!("zed-{uid}"));
            }
        } else if platform == PLATFORM_TRAE {
            meta.insert("trae_user_id".to_string(), uid);
        }
    }
    if let Some(dom) = get_field(&["domain"]) {
        meta.insert("domain".to_string(), dom);
    }
    if platform == PLATFORM_WINDSURF {
        if let Some(ws_key) = get_field(&["windsurf_api_key"]).or_else(|| api_key.clone()) {
            extra_secrets.insert("windsurf_api_key".to_string(), ws_key.clone());
            if at.is_none() {
                at = Some(ws_key);
            }
        }
    }

    if platform == PLATFORM_CODEX {
        let claims = extract_codex_jwt_claims(idt.as_deref(), at.as_deref());
        if email.is_none() {
            email = claims.email;
        }
        if display_name.is_none() {
            display_name = claims.name;
        }
        if plan_tier.is_none() {
            plan_tier = claims.plan_type;
        }
        if !meta.contains_key("chatgpt_account_id") {
            if let Some(aid) = claims.chatgpt_account_id {
                meta.insert("chatgpt_account_id".to_string(), aid);
            }
        }
        if !meta.contains_key("subscription_active_until") {
            if let Some(until) = claims.subscription_active_until {
                meta.insert("subscription_active_until".to_string(), until);
            }
        }
        if expiry_timestamp <= 0 {
            // 优先取 access_token 自身的 exp（通常 10 天），避免误用 1 小时有效期的 id_token exp
            expiry_timestamp = at
                .as_deref()
                .and_then(decode_jwt_exp_unverified)
                .unwrap_or(claims.exp);
        }
    } else if matches!(platform, PLATFORM_GEMINI_CLI | PLATFORM_ANTIGRAVITY) {
        if let Some((e, n)) = idt.as_deref().and_then(decode_jwt_email_unverified) {
            if email.is_none() {
                email = Some(e);
            }
            if display_name.is_none() {
                display_name = n;
            }
        }
        if expiry_timestamp <= 0 {
            if let Some(exp) = idt.as_deref().and_then(decode_jwt_exp_unverified) {
                expiry_timestamp = exp;
            }
        }
    } else if platform == PLATFORM_COPILOT {
        if let Some(ref u) = email {
            let login_only = u.trim_end_matches("@github.com").to_string();
            meta.entry("github_login".to_string()).or_insert(login_only);
        }
    }

    // 若仍未取得 email 且顶层 name 形如邮箱，用 name 兜底 email
    if email.is_none() {
        if let Some(ref n) = raw_name {
            if looks_like_email_address(n) {
                email = Some(n.clone());
            }
        }
    }
    // name 与最终 email 相同时不重复写进 label（保留有意义的自定义名称或显式 label/note）
    let label = explicit_label.or_else(|| {
        raw_name.filter(|n| {
            email
                .as_deref()
                .is_none_or(|e| !e.trim().eq_ignore_ascii_case(n.trim()))
        })
    });

    let raw_mode = get_field(&["auth_mode", "authMode"]);
    let raw_type = get_field(&["type"]);
    let auth_mode = normalize_import_auth_mode(
        raw_mode.as_deref(),
        raw_type.as_deref(),
        platform,
        rt.as_deref(),
        at.as_deref(),
        api_key.as_deref(),
        &extra_secrets,
    );
    if auth_mode == "api_key" {
        if plan_tier.is_none() {
            plan_tier = Some("API KEY".to_string());
        }
        if email.is_none() {
            if let Some(ref k) = api_key {
                let suffix: String = k
                    .chars()
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                email = Some(format!(
                    "{} API Key (…{suffix})",
                    platform_display_name(platform)
                ));
            }
        }
    }
    let valid = if auth_mode == "api_key" {
        api_key.is_some()
    } else {
        rt.is_some()
            || at.is_some()
            || api_key.is_some()
            || extra_secrets.contains_key("windsurf_api_key")
    };
    PlatformImportItem {
        line_number,
        email,
        display_name,
        auth_mode,
        plan_tier,
        refresh_token: rt,
        access_token: at,
        id_token: idt,
        expiry_timestamp,
        api_key,
        api_base_url,
        account_password: password,
        recovery_email: recovery,
        totp_secret: totp,
        label,
        provider_meta: meta,
        extra_secrets,
        valid,
        error: if valid {
            None
        } else {
            Some("JSON 中缺少 refresh_token / access_token / api_key".to_string())
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_pair_generates_rfc7636_s256_challenge() {
        let (verifier, challenge) = generate_pkce_pair();
        assert!(verifier.len() >= 43);
        assert!(!challenge.contains('='));
        let expected = BASE64_URL.encode(Sha256::digest(verifier.as_bytes()));
        assert_eq!(challenge, expected);
    }

    #[test]
    fn codex_oauth_url_and_wham_quota_parser_and_atomic_switch() {
        let url = build_codex_oauth_authorize_url(
            "http://localhost:1455/auth/callback",
            "st123",
            "chal456",
        )
        .expect("codex auth url");
        assert!(url.contains("client_id=app_EMoamEEZ73f0CkXaXp7hrann"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("originator=Codex+Desktop"));

        let now = 1_796_200_000i64;
        let wham_json = r#"{
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 22.0, "reset_after_seconds": 7200 },
                "secondary_window": { "used_percent": 100.0, "reset_after_seconds": 86400 }
            },
            "code_review_rate_limit": {
                "primary_window": { "used_percent": 0.0, "reset_after_seconds": 172800 }
            }
        }"#;
        let snap = parse_codex_wham_quota_snapshot(wham_json, now).expect("wham snap");
        assert_eq!(snap.plan_tier.as_deref(), Some("PLUS"));
        assert_eq!(snap.buckets.len(), 3);
        assert_eq!(snap.buckets[0].key, "codex:5h");
        assert!(snap.buckets[0].blocked_by_weekly); // 7d=0% 联动阻断 5h
        assert_eq!(snap.buckets[1].key, "codex:weekly");
        assert_eq!(snap.buckets[1].remaining_percent, 0);
        assert_eq!(snap.buckets[2].key, "codex:code_review");
        assert_eq!(snap.buckets[2].remaining_percent, 100);

        let dir = tempfile::tempdir().expect("tempdir");
        let mut acct = ManagedAccount {
            platform: PLATFORM_CODEX.to_string(),
            email: "tester@openai.local".to_string(),
            auth_mode: "oauth".to_string(),
            access_token: Some("at_codex_123".to_string()),
            refresh_token: Some("rt_codex_456".to_string()),
            ..ManagedAccount::default()
        };
        acct.provider_meta
            .insert("chatgpt_account_id".to_string(), "acct_demo_01".to_string());
        write_local_codex_credential(&acct, Some(dir.path())).expect("write codex auth");
        let auth_raw = fs::read_to_string(dir.path().join(".codex").join("auth.json")).expect("read auth raw");
        let auth_json: Value = serde_json::from_str(&auth_raw).expect("auth json");
        assert_eq!(auth_json.get("auth_mode").and_then(Value::as_str), Some("chatgpt"));
        assert!(auth_json.get("OPENAI_API_KEY").is_some_and(Value::is_null));
        let loaded = read_local_codex_credential(Some(dir.path()))
            .expect("read codex")
            .expect("present");
        assert_eq!(loaded.access_token.as_deref(), Some("at_codex_123"));
        assert_eq!(loaded.refresh_token.as_deref(), Some("rt_codex_456"));
        assert_eq!(
            loaded.provider_meta.get("chatgpt_account_id").map(String::as_str),
            Some("acct_demo_01")
        );

        let mut api_acct = ManagedAccount {
            platform: PLATFORM_CODEX.to_string(),
            email: "relay@openai.local".to_string(),
            auth_mode: "api_key".to_string(),
            ..ManagedAccount::default()
        };
        api_acct.set_api_key_secret(Some("sk-codex-test-123456".to_string()));
        write_local_codex_credential(&api_acct, Some(dir.path())).expect("write codex apikey");
        let api_raw = fs::read_to_string(dir.path().join(".codex").join("auth.json")).expect("read api raw");
        let api_json: Value = serde_json::from_str(&api_raw).expect("api json");
        assert_eq!(api_json.get("auth_mode").and_then(Value::as_str), Some("apikey"));
        assert_eq!(api_json.get("OPENAI_API_KEY").and_then(Value::as_str), Some("sk-codex-test-123456"));
        let loaded_api = read_local_codex_credential(Some(dir.path()))
            .expect("read codex api")
            .expect("present");
        assert_eq!(loaded_api.auth_mode, "api_key");
        assert_eq!(loaded_api.api_key.as_deref(), Some("sk-codex-test-123456"));
    }

    #[test]
    fn codex_auth_json_and_credentials_import_parser_handles_tokens_credentials_extra_and_platform_guard() {
        fn make_jwt(payload: Value) -> String {
            let h = BASE64_URL.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
            let p = BASE64_URL.encode(payload.to_string().as_bytes());
            format!("{h}.{p}.sig")
        }

        let id_exp = 1_773_601_299i64;
        let at_exp = 1_774_461_699i64;
        let id_jwt = make_jwt(json!({
            "email": "free.user@example.com",
            "name": "Free Tester",
            "exp": id_exp,
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "acct-uuid-free-01",
                "chatgpt_plan_type": "free"
            }
        }));
        let at_jwt = make_jwt(json!({
            "client_id": CODEX_OAUTH_CLIENT_ID,
            "exp": at_exp,
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "acct-uuid-free-01",
                "chatgpt_plan_type": "free"
            },
            "https://api.openai.com/profile": {
                "email": "free.user@example.com"
            }
        }));

        // 1. 标准 ~/.codex/auth.json 格式（auth_mode: "chatgpt" + tokens）
        let codex_auth_raw = json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": Value::Null,
            "tokens": {
                "id_token": id_jwt,
                "access_token": at_jwt,
                "refresh_token": "rt_standard_codex_001",
                "account_id": "acct-uuid-free-01"
            },
            "last_refresh": "2026-03-15T18:01:39Z"
        })
        .to_string();
        let std_items = parse_platform_import_batch(PLATFORM_CODEX, &codex_auth_raw);
        assert_eq!(std_items.len(), 1);
        assert!(std_items[0].valid);
        assert_eq!(std_items[0].auth_mode, "oauth");
        assert_eq!(std_items[0].email.as_deref(), Some("free.user@example.com"));
        assert_eq!(std_items[0].display_name.as_deref(), Some("Free Tester"));
        assert_eq!(std_items[0].plan_tier.as_deref(), Some("FREE"));
        assert_eq!(std_items[0].expiry_timestamp, at_exp);
        assert_eq!(
            std_items[0].provider_meta.get("chatgpt_account_id").map(String::as_str),
            Some("acct-uuid-free-01")
        );

        // 2. 单条外部 credentials + extra 结构（name == email 自动去重 label，workspace_id 兜底）
        let k12_at_jwt = make_jwt(json!({
            "client_id": CODEX_OAUTH_CLIENT_ID,
            "exp": 1_786_459_299i64,
            "https://api.openai.com/auth": {
                "chatgpt_plan_type": "k12"
            },
            "https://api.openai.com/profile": {
                "email": "student+alias@outlook.com",
                "name": "Student User"
            }
        }));
        let single_cred_raw = json!({
            "name": "student+alias@outlook.com",
            "platform": "openai",
            "type": "oauth",
            "credentials": {
                "access_token": k12_at_jwt,
                "refresh_token": "rt.1.sample_refresh_token_k12",
                "expires_at": 1_786_459_299i64,
                "plan_type": "k12"
            },
            "extra": {
                "email": "student+alias@outlook.com",
                "workspace_id": "ws-k12-uuid-99"
            }
        })
        .to_string();
        let cred_items = parse_platform_import_batch(PLATFORM_CODEX, &single_cred_raw);
        assert_eq!(cred_items.len(), 1);
        assert!(cred_items[0].valid);
        assert_eq!(cred_items[0].auth_mode, "oauth");
        assert_eq!(cred_items[0].email.as_deref(), Some("student+alias@outlook.com"));
        assert_eq!(cred_items[0].label, None);
        assert_eq!(cred_items[0].plan_tier.as_deref(), Some("K12"));
        assert_eq!(cred_items[0].expiry_timestamp, 1_786_459_299);
        assert_eq!(
            cred_items[0].provider_meta.get("chatgpt_account_id").map(String::as_str),
            Some("ws-k12-uuid-99")
        );

        // 3. 自定义 name 不等于 email 时保留为 label；API Key 模式识别 base_url
        let custom_api_raw = json!({
            "name": "企业主中转",
            "platform": "openai",
            "type": "apikey",
            "credentials": {
                "api_key": "sk-proj-custom-998877",
                "base_url": "https://relay.example.com/v1",
                "email": "ops@company.example"
            }
        })
        .to_string();
        let api_items = parse_platform_import_batch(PLATFORM_CODEX, &custom_api_raw);
        assert_eq!(api_items.len(), 1);
        assert!(api_items[0].valid);
        assert_eq!(api_items[0].auth_mode, "api_key");
        assert_eq!(api_items[0].plan_tier.as_deref(), Some("API KEY"));
        assert_eq!(api_items[0].label.as_deref(), Some("企业主中转"));
        assert_eq!(api_items[0].api_base_url.as_deref(), Some("https://relay.example.com/v1"));

        // 4. 单平台导入遇到其他平台条目时拒绝防串平台
        let wrong_plat_raw = json!({
            "name": "claude@example.com",
            "platform": "anthropic",
            "type": "apikey",
            "credentials": {
                "api_key": "sk-ant-api03-wrong-platform"
            }
        })
        .to_string();
        let wrong_items = parse_platform_import_batch(PLATFORM_CODEX, &wrong_plat_raw);
        assert_eq!(wrong_items.len(), 1);
        assert!(!wrong_items[0].valid);
        assert!(wrong_items[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("Claude Code"));
    }

    #[test]
    fn claude_usage_parser_and_proxy_preserving_api_key_and_oauth_switch() {
        let now = 1_796_200_000i64;
        let usage_json = r#"{
            "five_hour": { "utilization": 0.28, "resets_at": "2026-12-03T04:00:00Z" },
            "seven_day": { "utilization": 16.0, "resets_at": "2026-12-08T00:00:00Z" },
            "seven_day_sonnet": { "utilization": 9.0, "resets_at": "2026-12-08T00:00:00Z" },
            "seven_day_opus": { "utilization": 52.0, "resets_at": "2026-12-08T00:00:00Z" }
        }"#;
        let snap = parse_claude_usage_quota_snapshot(usage_json, now).expect("claude snap");
        assert_eq!(snap.plan_tier.as_deref(), Some("MAX"));
        assert_eq!(snap.buckets.len(), 4);
        assert_eq!(snap.buckets[0].remaining_percent, 72);
        assert_eq!(snap.buckets[3].key, "claude:opus");
        assert_eq!(snap.buckets[3].remaining_percent, 48);

        // 模拟已接管的 ~/.claude/settings.json（带 HTTP_PROXY/HTTPS_PROXY）
        let dir = tempfile::tempdir().expect("tempdir");
        let claude_dir = dir.path().join(".claude");
        fs::create_dir_all(&claude_dir).expect("mkdir");
        fs::write(
            claude_dir.join("settings.json"),
            r#"{"env":{"HTTP_PROXY":"http://127.0.0.1:17891","HTTPS_PROXY":"http://127.0.0.1:17891"}}"#,
        )
        .expect("seed settings");

        // 1. 切换至 API Key 模式 -> 必须保留代理变量
        let mut api_acct = ManagedAccount {
            platform: PLATFORM_CLAUDE.to_string(),
            email: "Corp Key".to_string(),
            auth_mode: "api_key".to_string(),
            ..ManagedAccount::default()
        };
        api_acct.set_api_key_secret(Some("sk-ant-api03-TESTKEY1234".to_string()));
        api_acct
            .provider_meta
            .insert("api_base_url".to_string(), "https://relay.example.com".to_string());
        write_local_claude_credential(&api_acct, Some(dir.path()), false).expect("write api key");
        let settings_after_key = fs::read_to_string(claude_dir.join("settings.json")).expect("read");
        assert!(settings_after_key.contains("127.0.0.1:17891"));
        assert!(settings_after_key.contains("sk-ant-api03-TESTKEY1234"));
        assert!(settings_after_key.contains("https://relay.example.com"));

        // 2. 切回 OAuth 模式 -> 清理 API Key 冲突但继续保留代理变量
        let oauth_acct = ManagedAccount {
            platform: PLATFORM_CLAUDE.to_string(),
            email: "pro@anthropic.local".to_string(),
            auth_mode: "oauth".to_string(),
            access_token: Some("sk-ant-oat01-TEST".to_string()),
            refresh_token: Some("sk-ant-ort01-TEST".to_string()),
            expiry_timestamp: 1_900_000_000,
            ..ManagedAccount::default()
        };
        write_local_claude_credential(&oauth_acct, Some(dir.path()), false).expect("write oauth");
        let settings_after_oauth = fs::read_to_string(claude_dir.join("settings.json")).expect("read");
        assert!(settings_after_oauth.contains("127.0.0.1:17891"));
        assert!(!settings_after_oauth.contains("sk-ant-api03-TESTKEY1234"));
        let cred = read_local_claude_credential(Some(dir.path()), false)
            .expect("read claude")
            .expect("present");
        assert_eq!(cred.auth_mode, "oauth");
        assert_eq!(cred.access_token.as_deref(), Some("sk-ant-oat01-TEST"));
    }

    #[test]
    fn gemini_cli_capture_switch_and_isolated_home_profile() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub_dir = tempfile::tempdir().expect("hub dir");
        let acct = ManagedAccount {
            id: "acct_gm01".to_string(),
            platform: PLATFORM_GEMINI_CLI.to_string(),
            email: "dev@gmail.com".to_string(),
            auth_mode: "oauth".to_string(),
            access_token: Some("ya29.gemini_test".to_string()),
            refresh_token: Some("1//0g_gemini_rt".to_string()),
            expiry_timestamp: 1_900_000_000,
            ..ManagedAccount::default()
        };
        write_local_gemini_cli_credential(&acct, Some(dir.path())).expect("write gemini");
        let loaded = read_local_gemini_cli_credential(Some(dir.path()))
            .expect("read gemini")
            .expect("present");
        assert_eq!(loaded.email, "dev@gmail.com");
        assert_eq!(loaded.refresh_token.as_deref(), Some("1//0g_gemini_rt"));

        let iso_home = prepare_isolated_gemini_cli_home(&acct, hub_dir.path()).expect("isolated");
        assert!(iso_home.join(".gemini").join("oauth_creds.json").is_file());
    }

    #[test]
    fn claude_primary_api_key_settings_env_and_gemini_oauth_creds_json_import() {
        // 1. Claude ~/.claude.json 片段（primaryApiKey + customApiKeyResponses）
        let claude_primary_raw = json!({
            "primaryApiKey": "sk-ant-api03-TEST-PRIMARY-KEY-1234567890-B5ukfgAA",
            "customApiKeyResponses": {
                "approved": ["1234567890-B5ukfgAA"]
            }
        })
        .to_string();
        let claude_items = parse_platform_import_batch(PLATFORM_CLAUDE, &claude_primary_raw);
        assert_eq!(claude_items.len(), 1);
        assert!(claude_items[0].valid);
        assert_eq!(claude_items[0].auth_mode, "api_key");
        assert_eq!(claude_items[0].plan_tier.as_deref(), Some("API KEY"));
        assert_eq!(
            claude_items[0].api_key.as_deref(),
            Some("sk-ant-api03-TEST-PRIMARY-KEY-1234567890-B5ukfgAA")
        );
        assert_eq!(
            claude_items[0].email.as_deref(),
            Some("Claude Code API Key (…fgAA)")
        );

        // 2. Claude ~/.claude/settings.json 片段（env.ANTHROPIC_AUTH_TOKEN + BASE_URL + MODEL）
        let claude_settings_raw = json!({
            "env": {
                "ANTHROPIC_AUTH_TOKEN": "sk-relay-bearer-9988",
                "ANTHROPIC_BASE_URL": "https://relay.claude.example/v1",
                "ANTHROPIC_MODEL": "claude-sonnet-4-5"
            }
        })
        .to_string();
        let settings_items = parse_platform_import_batch(PLATFORM_CLAUDE, &claude_settings_raw);
        assert_eq!(settings_items.len(), 1);
        assert!(settings_items[0].valid);
        assert_eq!(settings_items[0].auth_mode, "api_key");
        assert_eq!(
            settings_items[0].api_key.as_deref(),
            Some("sk-relay-bearer-9988")
        );
        assert_eq!(
            settings_items[0].api_base_url.as_deref(),
            Some("https://relay.claude.example/v1")
        );
        assert_eq!(
            settings_items[0]
                .provider_meta
                .get("claude_auth_env")
                .map(String::as_str),
            Some("ANTHROPIC_AUTH_TOKEN")
        );
        assert_eq!(
            settings_items[0]
                .provider_meta
                .get("model_override")
                .map(String::as_str),
            Some("claude-sonnet-4-5")
        );

        // 3. 本地 ~/.claude.json primaryApiKey 兜底读取（无 settings.json API Key 且无 .credentials.json）
        let tmp_home = tempfile::tempdir().expect("tmp home");
        fs::write(
            tmp_home.path().join(".claude.json"),
            r#"{"primaryApiKey":"sk-ant-api03-LOCAL-FALLBACK-9876"}"#,
        )
        .expect("write .claude.json");
        let local_claude = read_local_claude_credential(Some(tmp_home.path()), false)
            .expect("read local claude")
            .expect("present");
        assert_eq!(local_claude.auth_mode, "api_key");
        assert_eq!(
            local_claude.api_key.as_deref(),
            Some("sk-ant-api03-LOCAL-FALLBACK-9876")
        );
        assert_eq!(local_claude.email, "Claude API Key (…9876)");

        // 4. Gemini CLI 标准 ~/.gemini/oauth_creds.json 导入（解析毫秒 expiry_date 与 id_token email）
        let h = BASE64_URL.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let p = BASE64_URL.encode(
            json!({
                "iss": "https://accounts.google.com",
                "aud": "681255809395-oo8ft2oprdrnp9e3aqf6av3hmdib135j.apps.googleusercontent.com",
                "email": "gemini.tester@gmail.com",
                "exp": 1_774_463_011i64
            })
            .to_string()
            .as_bytes(),
        );
        let id_jwt = format!("{h}.{p}.sig");
        let gemini_creds_raw = json!({
            "access_token": "ya29.test_gemini_at",
            "scope": "https://www.googleapis.com/auth/userinfo.email openid https://www.googleapis.com/auth/cloud-platform",
            "token_type": "Bearer",
            "id_token": id_jwt,
            "expiry_date": 1_774_463_010_082i64,
            "refresh_token": "1//03test_gemini_refresh_token"
        })
        .to_string();
        let gm_items = parse_platform_import_batch(PLATFORM_GEMINI_CLI, &gemini_creds_raw);
        assert_eq!(gm_items.len(), 1);
        assert!(gm_items[0].valid);
        assert_eq!(gm_items[0].auth_mode, "oauth");
        assert_eq!(gm_items[0].email.as_deref(), Some("gemini.tester@gmail.com"));
        assert_eq!(gm_items[0].expiry_timestamp, 1_774_463_010);
        assert_eq!(
            gm_items[0].refresh_token.as_deref(),
            Some("1//03test_gemini_refresh_token")
        );
    }
}
