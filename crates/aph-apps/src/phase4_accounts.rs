//! Phase 4（Wave 4）通用 CLI / API-Key 多配置档案池引擎
//! - 一次性覆盖剩余 9 款终端代理（grok-build / opencode / openclaw / hermes / pi / minimax-code / kimi-code / deepseek-harness / oh-my-pi）
//! - 所有 API Key 均经由 ManagedAccount.extra_secrets 走 Vault 加密落盘，绝不写明文至 ~/.bashrc 或系统环境变量
//! - 切号后与「新开专线终端」无缝联动，通过一次性自毁脚本安全注入环境变量（绝不把明文 Key 暴露在命令行参数中）

use crate::multi_accounts::LocalPlatformCredential;
use aph_core::ManagedAccount;
use rand::RngCore;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const PLATFORM_GROK_BUILD: &str = "grok-build";
pub const PLATFORM_OPENCODE: &str = "opencode";
pub const PLATFORM_OPENCLAW: &str = "openclaw";
pub const PLATFORM_HERMES: &str = "hermes";
pub const PLATFORM_PI: &str = "pi";
pub const PLATFORM_MINIMAX_CODE: &str = "minimax-code";
pub const PLATFORM_KIMI_CODE: &str = "kimi-code";
pub const PLATFORM_DEEPSEEK_HARNESS: &str = "deepseek-harness";
pub const PLATFORM_OH_MY_PI: &str = "oh-my-pi";

#[derive(Debug, Clone, Copy)]
pub struct CliApiKeyPlatformSpec {
    pub platform: &'static str,
    pub display_name: &'static str,
    pub seat_id: &'static str,
    pub default_base_url: &'static str,
    pub primary_key_env: &'static str,
    pub alias_key_envs: &'static [&'static str],
    pub base_url_envs: &'static [&'static str],
    pub model_env: &'static str,
    pub credential_path_hint: &'static str,
}

pub const CLI_API_KEY_PLATFORMS: &[CliApiKeyPlatformSpec] = &[
    CliApiKeyPlatformSpec {
        platform: PLATFORM_GROK_BUILD,
        display_name: "Grok Build",
        seat_id: "grok-build",
        default_base_url: "https://api.x.ai/v1",
        primary_key_env: "XAI_API_KEY",
        alias_key_envs: &["GROK_API_KEY", "OPENAI_API_KEY"],
        base_url_envs: &["XAI_BASE_URL", "OPENAI_BASE_URL"],
        model_env: "GROK_MODEL",
        credential_path_hint: "Vault 加密档案 → 终端按需注入 XAI_API_KEY",
    },
    CliApiKeyPlatformSpec {
        platform: PLATFORM_OPENCODE,
        display_name: "OpenCode",
        seat_id: "opencode",
        default_base_url: "https://api.openai.com/v1",
        primary_key_env: "OPENAI_API_KEY",
        alias_key_envs: &["ANTHROPIC_API_KEY"],
        base_url_envs: &["OPENAI_BASE_URL", "ANTHROPIC_BASE_URL"],
        model_env: "OPENCODE_MODEL",
        credential_path_hint: "Vault 加密档案 → 终端按需注入 OPENAI_API_KEY",
    },
    CliApiKeyPlatformSpec {
        platform: PLATFORM_OPENCLAW,
        display_name: "OpenClaw",
        seat_id: "openclaw",
        default_base_url: "https://api.openai.com/v1",
        primary_key_env: "OPENCLAW_API_KEY",
        alias_key_envs: &["OPENAI_API_KEY"],
        base_url_envs: &["OPENAI_BASE_URL"],
        model_env: "OPENCLAW_MODEL",
        credential_path_hint: "Vault 加密档案 → 终端按需注入 OPENCLAW_API_KEY",
    },
    CliApiKeyPlatformSpec {
        platform: PLATFORM_HERMES,
        display_name: "Hermes",
        seat_id: "hermes",
        default_base_url: "https://api.openai.com/v1",
        primary_key_env: "HERMES_API_KEY",
        alias_key_envs: &["OPENAI_API_KEY"],
        base_url_envs: &["OPENAI_BASE_URL"],
        model_env: "HERMES_MODEL",
        credential_path_hint: "Vault 加密档案 → 终端按需注入 HERMES_API_KEY",
    },
    CliApiKeyPlatformSpec {
        platform: PLATFORM_PI,
        display_name: "Pi",
        seat_id: "pi",
        default_base_url: "https://api.openai.com/v1",
        primary_key_env: "PI_API_KEY",
        alias_key_envs: &["OPENAI_API_KEY", "ANTHROPIC_API_KEY"],
        base_url_envs: &["OPENAI_BASE_URL"],
        model_env: "PI_MODEL",
        credential_path_hint: "Vault 加密档案 → 终端按需注入 PI_API_KEY",
    },
    CliApiKeyPlatformSpec {
        platform: PLATFORM_MINIMAX_CODE,
        display_name: "MiniMax Code",
        seat_id: "minimax-code",
        default_base_url: "https://api.minimax.chat/v1",
        primary_key_env: "MINIMAX_API_KEY",
        alias_key_envs: &["ANTHROPIC_AUTH_TOKEN", "OPENAI_API_KEY"],
        base_url_envs: &["ANTHROPIC_BASE_URL", "OPENAI_BASE_URL"],
        model_env: "MINIMAX_MODEL",
        credential_path_hint: "Vault 加密档案 → 终端按需注入 MINIMAX_API_KEY",
    },
    CliApiKeyPlatformSpec {
        platform: PLATFORM_KIMI_CODE,
        display_name: "Kimi Code",
        seat_id: "kimi-code",
        default_base_url: "https://api.moonshot.cn/v1",
        primary_key_env: "MOONSHOT_API_KEY",
        alias_key_envs: &["KIMI_API_KEY", "OPENAI_API_KEY"],
        base_url_envs: &["OPENAI_BASE_URL"],
        model_env: "KIMI_MODEL",
        credential_path_hint: "Vault 加密档案 → 终端按需注入 MOONSHOT_API_KEY",
    },
    CliApiKeyPlatformSpec {
        platform: PLATFORM_DEEPSEEK_HARNESS,
        display_name: "DeepSeek Harness",
        seat_id: "deepseek-harness",
        default_base_url: "https://api.deepseek.com/v1",
        primary_key_env: "DEEPSEEK_API_KEY",
        alias_key_envs: &["OPENAI_API_KEY"],
        base_url_envs: &["DEEPSEEK_BASE_URL", "OPENAI_BASE_URL"],
        model_env: "DEEPSEEK_MODEL",
        credential_path_hint: "Vault 加密档案 → 终端按需注入 DEEPSEEK_API_KEY",
    },
    CliApiKeyPlatformSpec {
        platform: PLATFORM_OH_MY_PI,
        display_name: "Oh My Pi",
        seat_id: "oh-my-pi",
        default_base_url: "https://api.openai.com/v1",
        primary_key_env: "OMP_API_KEY",
        alias_key_envs: &["PI_API_KEY", "OPENAI_API_KEY"],
        base_url_envs: &["OPENAI_BASE_URL"],
        model_env: "OMP_MODEL",
        credential_path_hint: "Vault 加密档案 → 终端按需注入 OMP_API_KEY",
    },
];

pub fn find_cli_api_key_spec(platform: &str) -> Option<&'static CliApiKeyPlatformSpec> {
    let lower = platform.trim().to_ascii_lowercase();
    CLI_API_KEY_PLATFORMS
        .iter()
        .find(|s| s.platform == lower || s.seat_id == lower)
}

pub fn is_generic_cli_api_key_platform(platform: &str) -> bool {
    find_cli_api_key_spec(platform).is_some()
}

/// 严格校验环境变量名合法性（仅允许 ASCII 字母/数字/下划线且不以数字开头，杜绝脚本注入）
pub fn is_safe_env_var_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// 脱敏展示密钥末尾 4 位（长度不足时全掩码）
pub fn mask_secret_tail(secret: &str) -> String {
    let s = secret.trim();
    let count = s.chars().count();
    if count <= 6 {
        return "***".to_string();
    }
    let tail: String = s
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("***{tail}")
}

/// 为指定通用 CLI 平台的激活 API Key 档案构造安全环境变量映射与严格脱敏的终端提示横幅
pub fn build_cli_profile_env_vars(
    platform: &str,
    acct: &ManagedAccount,
) -> Option<(BTreeMap<String, String>, String)> {
    let spec = find_cli_api_key_spec(platform)?;
    let api_key = acct
        .api_key_secret()
        .or_else(|| acct.access_token.clone())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;

    let mut env = BTreeMap::new();
    env.insert(spec.primary_key_env.to_string(), api_key.clone());
    for alias in spec.alias_key_envs {
        env.insert((*alias).to_string(), api_key.clone());
    }

    let base_url = acct
        .provider_meta
        .get("api_base_url")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(spec.default_base_url);
    for b_env in spec.base_url_envs {
        env.insert((*b_env).to_string(), base_url.to_string());
    }

    let model_opt = acct
        .provider_meta
        .get("model_override")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    if let Some(model) = model_opt {
        env.insert(spec.model_env.to_string(), model.to_string());
    }

    let profile_name = acct
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(acct.email.as_str());
    let masked = mask_secret_tail(&api_key);
    let model_hint = model_opt
        .map(|m| format!(" · 模型 {m}"))
        .unwrap_or_default();
    let banner = format!(
        "已安全注入激活档案：{} ({}={} · {}{})",
        profile_name, spec.primary_key_env, masked, base_url, model_hint
    );
    Some((env, banner))
}

/// 从当前进程环境变量（或测试注入的模拟 env 表）只读捕获通用 CLI 席位已配置的 API Key
pub fn capture_local_cli_env_credential(
    platform: &str,
    custom_env: Option<&BTreeMap<String, String>>,
) -> Result<Option<LocalPlatformCredential>, String> {
    let Some(spec) = find_cli_api_key_spec(platform) else {
        return Ok(None);
    };
    let read_env = |k: &str| -> Option<String> {
        if let Some(map) = custom_env {
            map.get(k)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        } else {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        }
    };

    let mut found_key = read_env(spec.primary_key_env);
    if found_key.is_none() {
        for alias in spec.alias_key_envs {
            if let Some(v) = read_env(alias) {
                found_key = Some(v);
                break;
            }
        }
    }
    let Some(api_key) = found_key else {
        return Ok(None);
    };

    let mut found_base = None;
    for b_env in spec.base_url_envs {
        if let Some(v) = read_env(b_env) {
            found_base = Some(v);
            break;
        }
    }
    let found_model = read_env(spec.model_env);

    let mut meta = BTreeMap::new();
    meta.insert(
        "api_base_url".to_string(),
        found_base.unwrap_or_else(|| spec.default_base_url.to_string()),
    );
    if let Some(m) = found_model {
        meta.insert("model_override".to_string(), m);
    }
    let masked = mask_secret_tail(&api_key);
    Ok(Some(LocalPlatformCredential {
        platform: spec.platform.to_string(),
        auth_mode: "api_key".to_string(),
        email: format!("{} 环境变量 ({masked})", spec.display_name),
        display_name: Some(format!("{} 本机环境变量", spec.display_name)),
        plan_tier: Some("API KEY".to_string()),
        access_token: None,
        refresh_token: None,
        id_token: None,
        api_key: Some(api_key),
        expiry_timestamp: 0,
        provider_meta: meta,
        extra_secrets: BTreeMap::new(),
        note: None,
    }))
}

/// 安全转义 PowerShell 单引号字面量：
/// 除 ASCII `'` 外，PowerShell 还将 Unicode 弯单引号（‘ ’ ‚ ‛）识别为字符串定界符，必须一并双写转义，
/// 同时剥离 `\r` / `\n` / `\0` 防止换行注入。
pub fn escape_pwsh_single_safe(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\r' | '\n' | '\0' => {}
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => {
                out.push(ch);
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

/// 清理超过 5 分钟未被自毁的遗留一次性环境脚本
fn prune_stale_ephemeral_scripts(dir: &Path, prefix: &str, suffix: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let cutoff = std::time::Duration::from_secs(300);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with(prefix) || !name_str.ends_with(suffix) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if modified.elapsed().map(|age| age > cutoff).unwrap_or(false) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
}

/// 生成一次性自毁 PowerShell 环境变量加载脚本（避免任何 API Key 出现在命令行参数中）
pub fn write_ephemeral_pwsh_env_script(
    temp_dir: &Path,
    env_map: &BTreeMap<String, String>,
    masked_banner: Option<&str>,
) -> Result<PathBuf, String> {
    fs::create_dir_all(temp_dir).map_err(|e| format!("创建临时脚本目录失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(temp_dir, fs::Permissions::from_mode(0o700));
    }
    prune_stale_ephemeral_scripts(temp_dir, "aph-cli-env-", ".ps1");

    let mut lines = Vec::with_capacity(env_map.len() + 3);
    for (k, v) in env_map {
        if !is_safe_env_var_name(k) {
            continue;
        }
        lines.push(format!("$env:{k}='{}'", escape_pwsh_single_safe(v)));
    }
    if let Some(banner) = masked_banner.filter(|s| !s.trim().is_empty()) {
        lines.push(format!(
            "Write-Host '[Agent Proxy Hub] {}' -ForegroundColor Yellow",
            escape_pwsh_single_safe(banner)
        ));
    }
    // 加载完毕立即自毁脚本，不留存磁盘明文
    lines.push("Remove-Item -LiteralPath $MyInvocation.MyCommand.Path -Force -ErrorAction SilentlyContinue".to_string());

    let content = lines.join("\r\n") + "\r\n";
    let mut bytes = Vec::with_capacity(content.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(content.as_bytes());

    let mut last_err = String::new();
    for _ in 0..5 {
        let mut rnd = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut rnd);
        let hex: String = rnd.iter().map(|b| format!("{b:02x}")).collect();
        let script_path = temp_dir.join(format!("aph-cli-env-{hex}.ps1"));

        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&script_path) {
            Ok(mut f) => {
                use std::io::Write;
                f.write_all(&bytes)
                    .map_err(|e| format!("写入一次性环境变量脚本失败: {e}"))?;
                let _ = f.sync_all();
                return Ok(script_path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = e.to_string();
                continue;
            }
            Err(e) => return Err(format!("创建一次性环境变量脚本失败: {e}")),
        }
    }
    Err(format!("创建一次性环境变量脚本冲突过多: {last_err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase4_all_9_cli_specs_env_mapping_and_masked_ephemeral_script() {
        assert_eq!(CLI_API_KEY_PLATFORMS.len(), 9);
        for spec in CLI_API_KEY_PLATFORMS {
            assert!(is_generic_cli_api_key_platform(spec.platform));
            assert!(is_safe_env_var_name(spec.primary_key_env));
            assert!(is_safe_env_var_name(spec.model_env));
        }

        let mut acct = ManagedAccount {
            platform: PLATFORM_DEEPSEEK_HARNESS.to_string(),
            email: "公司 DeepSeek 结算 Key".to_string(),
            auth_mode: "api_key".to_string(),
            ..ManagedAccount::default()
        };
        acct.set_api_key_secret(Some("sk-ds-SUPER_SECRET_KEY_8899".to_string()));
        acct.provider_meta.insert(
            "api_base_url".to_string(),
            "https://relay.deepseek.example/v1".to_string(),
        );
        acct.provider_meta
            .insert("model_override".to_string(), "deepseek-reasoner".to_string());

        let (env, banner) = build_cli_profile_env_vars(PLATFORM_DEEPSEEK_HARNESS, &acct)
            .expect("build env vars");
        assert_eq!(
            env.get("DEEPSEEK_API_KEY").map(String::as_str),
            Some("sk-ds-SUPER_SECRET_KEY_8899")
        );
        assert_eq!(
            env.get("OPENAI_API_KEY").map(String::as_str),
            Some("sk-ds-SUPER_SECRET_KEY_8899")
        );
        assert_eq!(
            env.get("DEEPSEEK_BASE_URL").map(String::as_str),
            Some("https://relay.deepseek.example/v1")
        );
        assert_eq!(
            env.get("DEEPSEEK_MODEL").map(String::as_str),
            Some("deepseek-reasoner")
        );
        assert!(!banner.contains("SUPER_SECRET_KEY"));
        assert!(banner.contains("***8899"));

        let tmp = tempfile::tempdir().unwrap();
        let script = write_ephemeral_pwsh_env_script(tmp.path(), &env, Some(&banner)).unwrap();
        let body = fs::read_to_string(&script).unwrap();
        assert!(body.contains("$env:DEEPSEEK_API_KEY='sk-ds-SUPER_SECRET_KEY_8899'"));
        assert!(body.contains("Remove-Item -LiteralPath $MyInvocation.MyCommand.Path"));
        assert!(body.contains("***8899"));

        // 验证环境变量捕获
        let mut fake_env = BTreeMap::new();
        fake_env.insert("XAI_API_KEY".to_string(), "xai-test-key-4321".to_string());
        fake_env.insert("XAI_BASE_URL".to_string(), "https://api.x.ai/v1".to_string());
        let cap = capture_local_cli_env_credential(PLATFORM_GROK_BUILD, Some(&fake_env))
            .unwrap()
            .expect("captured grok");
        assert_eq!(cap.api_key.as_deref(), Some("xai-test-key-4321"));
        assert!(cap.email.contains("***4321"));
        assert!(!cap.email.contains("xai-test-key"));
    }
}
