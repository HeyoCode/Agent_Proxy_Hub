//! 跨平台配置持久化仓库（~/.agent-proxy-hub/state.json），支持 23 款默认 AI 席位、
//! 敏感字段静态加密迁移、瞬态 I/O 重试、损坏备份与符号链接防劫持。

use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use crate::logger::{default_hub_home_dir, HubEventLogger};
use crate::models::{
    is_sensitive_extra_key, AppSeat, HubStateDocument, HubUiPreferences, IsolationSettings,
    ManagedAccount, ProxyNode, ProxyProtocol, SubscriptionSource,
};
use crate::vault::{write_private_bytes_atomic, CredentialVault, VaultError};

pub struct HubStateStore {
    state_path: PathBuf,
    vault: CredentialVault,
    io_lock: Mutex<()>,
}

impl HubStateStore {
    pub fn new(custom_directory: Option<&Path>) -> io::Result<Self> {
        let dir = match custom_directory {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => default_hub_home_dir(),
        };
        fs::create_dir_all(&dir)?;
        let state_path = dir.join("state.json");
        let vault = CredentialVault::new(&dir)?;
        Ok(Self {
            state_path,
            vault,
            io_lock: Mutex::new(()),
        })
    }

    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    pub fn hub_dir(&self) -> &Path {
        self.state_path.parent().unwrap_or_else(|| Path::new("."))
    }

    pub fn vault(&self) -> &CredentialVault {
        &self.vault
    }

    pub fn load_or_create_default(&self) -> Result<HubStateDocument, VaultError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| VaultError::Crypto("配置存储锁中毒".to_string()))?;

        if self.state_path.exists() {
            let json = read_state_with_retry(&self.state_path)?;
            match serde_json::from_str::<HubStateDocument>(&json) {
                Ok(mut doc) => {
                    let needs_migration = detect_unencrypted_secrets(&doc);
                    self.decrypt_secrets_in_place(&mut doc);
                    ensure_defaults(&mut doc);
                    if needs_migration {
                        if let Err(err) = self.save_locked(&doc) {
                            HubEventLogger::default_logger().warn(
                                "STORAGE",
                                format!("自动加密迁移 state.json 失败，保留已加载配置：{err}"),
                            );
                        }
                    }
                    return Ok(doc);
                }
                Err(err) => {
                    backup_corrupt_state_file(&self.state_path, &err.to_string());
                }
            }
        }

        let created = create_default_document();
        self.save_locked(&created)?;
        Ok(created)
    }

    pub fn save(&self, doc: &HubStateDocument) -> Result<(), VaultError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| VaultError::Crypto("配置存储锁中毒".to_string()))?;
        self.save_locked(doc)
    }

    fn save_locked(&self, doc: &HubStateDocument) -> Result<(), VaultError> {
        reject_symlink_path(&self.state_path)?;
        let tmp_path = PathBuf::from(format!("{}.tmp", self.state_path.display()));
        reject_symlink_path(&tmp_path)?;

        let protected_clone = self.create_encrypted_clone(doc)?;
        let json = serde_json::to_string_pretty(&protected_clone)
            .map_err(|e| VaultError::Crypto(format!("序列化 state.json 失败: {e}")))?;
        write_private_bytes_atomic(&tmp_path, &self.state_path, json.as_bytes())?;
        Ok(())
    }

    fn decrypt_secrets_in_place(&self, doc: &mut HubStateDocument) {
        for node in &mut doc.nodes {
            if let Some(ref pwd) = node.password {
                if !pwd.is_empty() {
                    let plain = self.vault.unprotect(pwd);
                    node.has_credential = !plain.is_empty();
                    node.password = Some(plain);
                }
            }
            if node.is_sensitive_username() {
                if let Some(ref user) = node.username {
                    let plain = self.vault.unprotect(user);
                    if !plain.is_empty() {
                        node.has_credential = true;
                    }
                    node.username = Some(plain);
                }
            }
            if let Some(ref mut extra) = node.extra {
                let keys: Vec<String> = extra.keys().cloned().collect();
                for k in keys {
                    if is_sensitive_extra_key(&k) {
                        if let Some(v) = extra.get(&k).cloned() {
                            if !v.is_empty() {
                                let plain = self.vault.unprotect(&v);
                                if !plain.is_empty() {
                                    node.has_credential = true;
                                }
                                extra.insert(k, plain);
                            }
                        }
                    }
                }
            }
        }

        for sub in &mut doc.subscriptions {
            sub.url = self.vault.unprotect(&sub.url);
            if let Some(ref p) = sub.proxy_url {
                if !p.is_empty() {
                    sub.proxy_url = Some(self.vault.unprotect(p));
                }
            }
        }

        if let Some(ref pwd) = doc.preferences.web_dav_password {
            if !pwd.is_empty() {
                let plain = self.vault.unprotect(pwd);
                doc.preferences.has_web_dav_password = !plain.is_empty();
                doc.preferences.web_dav_password = Some(plain);
            }
        }
        if let Some(ref pass) = doc.preferences.web_dav_sync_passphrase {
            if !pass.is_empty() {
                let plain = self.vault.unprotect(pass);
                doc.preferences.has_sync_passphrase = !plain.is_empty();
                doc.preferences.web_dav_sync_passphrase = Some(plain);
            }
        }
        if let Some(ref sec) = doc.preferences.agy_oauth_client_secret {
            if !sec.is_empty() {
                let plain = self.vault.unprotect(sec);
                doc.preferences.has_agy_oauth_client_secret = !plain.is_empty();
                doc.preferences.agy_oauth_client_secret = Some(plain);
            }
        }
        for acct in &mut doc.accounts {
            if let Some(ref rt) = acct.refresh_token {
                if !rt.is_empty() {
                    acct.refresh_token = Some(self.vault.unprotect(rt));
                }
            }
            if let Some(ref at) = acct.access_token {
                if !at.is_empty() {
                    acct.access_token = Some(self.vault.unprotect(at));
                }
            }
            if let Some(ref idt) = acct.id_token {
                if !idt.is_empty() {
                    acct.id_token = Some(self.vault.unprotect(idt));
                }
            }
            if let Some(ref pwd) = acct.account_password {
                if !pwd.is_empty() {
                    acct.account_password = Some(self.vault.unprotect(pwd));
                }
            }
            if let Some(ref rec) = acct.recovery_email {
                if !rec.is_empty() {
                    acct.recovery_email = Some(self.vault.unprotect(rec));
                }
            }
            if let Some(ref totp) = acct.totp_secret {
                if !totp.is_empty() {
                    acct.totp_secret = Some(self.vault.unprotect(totp));
                }
            }
            if let Some(ref extra) = acct.extra_secrets {
                if !extra.is_empty() {
                    acct.extra_secrets = Some(self.vault.unprotect(extra));
                }
            }
        }
        if let Some(ref k) = doc.isolation.ipqs_api_key {
            if !k.is_empty() {
                let plain = self.vault.unprotect(k);
                doc.isolation.has_ipqs_api_key = !plain.is_empty();
                doc.isolation.ipqs_api_key = Some(plain);
            }
        }
        if let Some(ref k) = doc.isolation.ip_api_is_key {
            if !k.is_empty() {
                let plain = self.vault.unprotect(k);
                doc.isolation.has_ip_api_is_key = !plain.is_empty();
                doc.isolation.ip_api_is_key = Some(plain);
            }
        }
    }

    fn create_encrypted_clone(&self, doc: &HubStateDocument) -> Result<HubStateDocument, VaultError> {
        let iso = &doc.isolation;
        let enc_ipqs = match iso.ipqs_api_key.as_deref() {
            Some(s) if !s.is_empty() => Some(self.vault.protect(s)?),
            other => other.map(str::to_string),
        };
        let enc_ipapi = match iso.ip_api_is_key.as_deref() {
            Some(s) if !s.is_empty() => Some(self.vault.protect(s)?),
            other => other.map(str::to_string),
        };
        let protected_iso = IsolationSettings {
            ipqs_api_key: enc_ipqs,
            has_ipqs_api_key: iso.ipqs_api_key.as_deref().is_some_and(|s| !s.is_empty())
                || iso.has_ipqs_api_key,
            ip_api_is_key: enc_ipapi,
            has_ip_api_is_key: iso.ip_api_is_key.as_deref().is_some_and(|s| !s.is_empty())
                || iso.has_ip_api_is_key,
            ..iso.clone()
        };

        let pref = &doc.preferences;
        let enc_wd_pwd = match pref.web_dav_password.as_deref() {
            Some(s) if !s.is_empty() => Some(self.vault.protect(s)?),
            other => other.map(str::to_string),
        };
        let enc_wd_pass = match pref.web_dav_sync_passphrase.as_deref() {
            Some(s) if !s.is_empty() => Some(self.vault.protect(s)?),
            other => other.map(str::to_string),
        };
        let enc_oauth_sec = match pref.agy_oauth_client_secret.as_deref() {
            Some(s) if !s.is_empty() => Some(self.vault.protect(s)?),
            other => other.map(str::to_string),
        };
        let protected_pref = HubUiPreferences {
            web_dav_password: enc_wd_pwd,
            web_dav_sync_passphrase: enc_wd_pass,
            agy_oauth_client_secret: enc_oauth_sec,
            has_web_dav_password: pref
                .web_dav_password
                .as_deref()
                .is_some_and(|s| !s.is_empty())
                || pref.has_web_dav_password,
            has_sync_passphrase: pref
                .web_dav_sync_passphrase
                .as_deref()
                .is_some_and(|s| !s.is_empty())
                || pref.has_sync_passphrase,
            has_agy_oauth_client_secret: pref
                .agy_oauth_client_secret
                .as_deref()
                .is_some_and(|s| !s.is_empty())
                || pref.has_agy_oauth_client_secret,
            seat_sort_mode: if pref.seat_sort_mode.eq_ignore_ascii_case("manual") {
                "manual".to_string()
            } else {
                "frequency".to_string()
            },
            ..pref.clone()
        };

        let mut protected_subs = Vec::with_capacity(doc.subscriptions.len());
        for s in &doc.subscriptions {
            let enc_url = self.vault.protect(&s.url)?;
            let enc_proxy = match s.proxy_url.as_deref() {
                Some(p) if !p.is_empty() => Some(self.vault.protect(p)?),
                other => other.map(str::to_string),
            };
            protected_subs.push(SubscriptionSource {
                url: enc_url,
                proxy_url: enc_proxy,
                ..s.clone()
            });
        }

        let mut protected_nodes = Vec::with_capacity(doc.nodes.len());
        for n in &doc.nodes {
            let cloned_extra = match &n.extra {
                Some(map) => {
                    let mut out = HashMap::with_capacity(map.len());
                    for (k, v) in map {
                        if is_sensitive_extra_key(k) && !v.is_empty() {
                            out.insert(k.clone(), self.vault.protect(v)?);
                        } else {
                            out.insert(k.clone(), v.clone());
                        }
                    }
                    Some(out)
                }
                None => None,
            };

            let enc_username = if n.is_sensitive_username() {
                match n.username.as_deref() {
                    Some(u) if !u.is_empty() => Some(self.vault.protect(u)?),
                    other => other.map(str::to_string),
                }
            } else {
                n.username.clone()
            };

            let enc_password = match n.password.as_deref() {
                Some(p) if !p.is_empty() => Some(self.vault.protect(p)?),
                other => other.map(str::to_string),
            };

            let has_cred = n.password.as_deref().is_some_and(|p| !p.is_empty())
                || n.is_sensitive_username()
                || n.has_credential;

            protected_nodes.push(ProxyNode {
                username: enc_username,
                password: enc_password,
                has_credential: has_cred,
                extra: cloned_extra,
                ..n.clone()
            });
        }

        let mut protected_accounts = Vec::with_capacity(doc.accounts.len());
        for acct in &doc.accounts {
            let protect_opt = |v: Option<&str>| -> Result<Option<String>, VaultError> {
                match v {
                    Some(s) if !s.is_empty() => Ok(Some(self.vault.protect(s)?)),
                    other => Ok(other.map(str::to_string)),
                }
            };
            protected_accounts.push(ManagedAccount {
                refresh_token: protect_opt(acct.refresh_token.as_deref())?,
                access_token: protect_opt(acct.access_token.as_deref())?,
                id_token: protect_opt(acct.id_token.as_deref())?,
                account_password: protect_opt(acct.account_password.as_deref())?,
                recovery_email: protect_opt(acct.recovery_email.as_deref())?,
                totp_secret: protect_opt(acct.totp_secret.as_deref())?,
                extra_secrets: protect_opt(acct.extra_secrets.as_deref())?,
                ..acct.clone()
            });
        }

        Ok(HubStateDocument {
            isolation: protected_iso,
            host_api_port: doc.host_api_port,
            custom_pricings: doc.custom_pricings.clone(),
            quota_settings: doc.quota_settings.clone(),
            seats: doc.seats.clone(),
            instances: doc.instances.clone(),
            preferences: protected_pref,
            subscriptions: protected_subs,
            accounts: protected_accounts,
            nodes: protected_nodes,
        })
    }
}

fn read_state_with_retry(path: &Path) -> io::Result<String> {
    let delays_ms = [30u64, 80, 150];
    let mut last_err = None;
    for attempt in 0..=delays_ms.len() {
        match fs::read_to_string(path) {
            Ok(s) => return Ok(s),
            Err(e) => {
                last_err = Some(e);
                if attempt < delays_ms.len() {
                    thread::sleep(Duration::from_millis(delays_ms[attempt]));
                }
            }
        }
    }
    Err(io::Error::new(
        last_err
            .as_ref()
            .map(io::Error::kind)
            .unwrap_or(io::ErrorKind::Other),
        format!(
            "读取配置文件 {} 失败（文件被占用或权限不足），已中止覆写以保护历史数据。",
            path.display()
        ),
    ))
}

fn backup_corrupt_state_file(path: &Path, reason: &str) {
    let backup_path = format!(
        "{}.corrupt-{}.bak",
        path.display(),
        Utc::now().format("%Y%m%d%H%M%S")
    );
    match fs::copy(path, &backup_path) {
        Ok(_) => {
            let short_name = Path::new(&backup_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("state.json.bak");
            HubEventLogger::default_logger().warn(
                "STORAGE",
                format!("检测到 state.json 损坏（{reason}），已备份至 {short_name} 并重建默认配置。"),
            );
        }
        Err(err) => {
            HubEventLogger::default_logger()
                .warn("STORAGE", format!("备份损坏 state.json 失败：{err}"));
        }
    }
}

fn reject_symlink_path(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("安全拦截：拒绝写入符号链接路径 {}", path.display()),
                ));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("安全拦截：拒绝写入符号链接路径 {}", path.display()),
                    ));
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Ok(()),
    }
}

fn detect_unencrypted_secrets(doc: &HubStateDocument) -> bool {
    for node in &doc.nodes {
        if node
            .password
            .as_deref()
            .is_some_and(|p| !p.is_empty() && !CredentialVault::is_encrypted(p))
        {
            return true;
        }
        if node.is_sensitive_username()
            && node
                .username
                .as_deref()
                .is_some_and(|u| !CredentialVault::is_encrypted(u))
        {
            return true;
        }
        if let Some(ref extra) = node.extra {
            for (k, v) in extra {
                if is_sensitive_extra_key(k) && !v.is_empty() && !CredentialVault::is_encrypted(v)
                {
                    return true;
                }
            }
        }
    }
    for sub in &doc.subscriptions {
        if !sub.url.is_empty() && !CredentialVault::is_encrypted(&sub.url) {
            return true;
        }
        if sub
            .proxy_url
            .as_deref()
            .is_some_and(|p| !p.is_empty() && !CredentialVault::is_encrypted(p))
        {
            return true;
        }
    }
    if doc
        .preferences
        .web_dav_password
        .as_deref()
        .is_some_and(|p| !p.is_empty() && !CredentialVault::is_encrypted(p))
    {
        return true;
    }
    if doc
        .preferences
        .web_dav_sync_passphrase
        .as_deref()
        .is_some_and(|p| !p.is_empty() && !CredentialVault::is_encrypted(p))
    {
        return true;
    }
    if doc
        .preferences
        .agy_oauth_client_secret
        .as_deref()
        .is_some_and(|p| !p.is_empty() && !CredentialVault::is_encrypted(p))
    {
        return true;
    }
    for acct in &doc.accounts {
        for field in [
            acct.refresh_token.as_deref(),
            acct.access_token.as_deref(),
            acct.id_token.as_deref(),
            acct.account_password.as_deref(),
            acct.recovery_email.as_deref(),
            acct.totp_secret.as_deref(),
            acct.extra_secrets.as_deref(),
        ] {
            if field.is_some_and(|s| !s.is_empty() && !CredentialVault::is_encrypted(s)) {
                return true;
            }
        }
    }
    if doc
        .isolation
        .ipqs_api_key
        .as_deref()
        .is_some_and(|k| !k.is_empty() && !CredentialVault::is_encrypted(k))
    {
        return true;
    }
    if doc
        .isolation
        .ip_api_is_key
        .as_deref()
        .is_some_and(|k| !k.is_empty() && !CredentialVault::is_encrypted(k))
    {
        return true;
    }
    false
}

/// 无损增量补齐新增支持的内置 23 个 AI 应用席位（保留用户所有已有席位配置不动）
pub fn ensure_defaults(doc: &mut HubStateDocument) {
    // 存量老用户从不支持 language 字段的旧版升级时平滑保留简体中文，新安装保持跟随系统
    if doc.preferences.language.trim().is_empty() {
        doc.preferences.language = if doc.preferences.last_run_version.is_some() {
            "zh-CN".to_string()
        } else {
            "system".to_string()
        };
    } else {
        doc.preferences.language =
            crate::models::normalize_language_pref(&doc.preferences.language).to_string();
    }

    let defaults = create_default_seats();
    if doc.seats.is_empty() {
        doc.seats = defaults;
        return;
    }

    // 自动修复 v2.6.6 遗留的 gemini-desktop --proxy-server 启动命令（官方客户端禁止该参数）
    for s in &mut doc.seats {
        if s.id.eq_ignore_ascii_case("gemini-desktop") {
            if s.launch_command_win
                .as_deref()
                .is_some_and(|c| c.contains("--proxy-server"))
            {
                s.launch_command_win = Some("Gemini".to_string());
            }
            if s.launch_command_mac
                .as_deref()
                .is_some_and(|c| c.contains("--proxy-server"))
            {
                s.launch_command_mac = Some("open -a Gemini".to_string());
            }
            if s.capture_mode.contains("环境变量/进程分流") {
                s.capture_mode = format!(
                    "智能双模 :{}（Clash 进程热桥接 / 独立桌面容器直连）",
                    s.local_port
                );
            }
        }
    }

    let existing_ids: HashSet<String> = doc.seats.iter().map(|s| s.id.to_lowercase()).collect();
    let mut used_ports: HashSet<i32> = doc.seats.iter().map(|s| s.local_port).collect();
    let default_node_id = doc
        .nodes
        .first()
        .map(|n| n.id.clone())
        .unwrap_or_else(|| "direct-phy".to_string());

    for mut def in defaults {
        if existing_ids.contains(&def.id.to_lowercase()) {
            continue;
        }
        let mut port = def.local_port;
        while used_ports.contains(&port) {
            port += 1;
        }
        def.local_port = port;
        def.bound_node_id = Some(default_node_id.clone());
        def.enabled = false;
        used_ports.insert(port);
        doc.seats.push(def);
    }
}

pub fn create_default_document() -> HubStateDocument {
    HubStateDocument {
        isolation: IsolationSettings::default(),
        nodes: vec![ProxyNode {
            id: "direct-phy".to_string(),
            name: "物理网卡直出通道（无上游代理示例）".to_string(),
            group: "本地直出".to_string(),
            protocol: ProxyProtocol::DIRECT_PHYSICAL,
            host: "physical-nic".to_string(),
            port: 0,
            enabled: true,
            status: "online".to_string(),
            exit_ip: "物理网卡直出".to_string(),
            isp_summary: "硬件网卡直绑示例 · 建议导入您的 SOCKS5/HTTP 专线替换".to_string(),
            ai_reachability: vec!["直连通道".to_string()],
            ..ProxyNode::default()
        }],
        seats: create_default_seats(),
        ..HubStateDocument::default()
    }
}

fn seat(
    id: &str,
    glyph: &str,
    name: &str,
    subtitle: &str,
    process_win: &str,
    process_mac: &str,
    local_port: i32,
    enabled: bool,
    capture_mode: &str,
    launch_win: &str,
    launch_mac: &str,
) -> AppSeat {
    AppSeat {
        id: id.to_string(),
        glyph: glyph.to_string(),
        name: name.to_string(),
        subtitle: subtitle.to_string(),
        process_win: process_win.to_string(),
        process_mac: process_mac.to_string(),
        local_port,
        bound_node_id: Some("direct-phy".to_string()),
        enabled,
        kill_switch_enabled: true,
        capture_mode: capture_mode.to_string(),
        launch_command_win: Some(launch_win.to_string()),
        launch_command_mac: Some(launch_mac.to_string()),
        ..AppSeat::default()
    }
}

/// 全部 23 款内置 AI 应用席位模板
pub fn create_default_seats() -> Vec<AppSeat> {
    vec![
        seat("claude", "CL", "Claude", "Claude Desktop + Claude Code CLI", "claude.exe / node.exe", "Claude.app", 17891, true, "独立端口 :17891 + CLI 注入", "claude", "open -a Claude"),
        seat("chatgpt", "GP", "ChatGPT", "Codex CLI（终端编码代理）", "codex.exe", "codex", 17892, true, "独立端口 :17892 + CLI 注入", "codex", "codex"),
        seat("agy", "AG", "Antigravity", "Antigravity IDE + Agent 内核", "Antigravity.exe", "Antigravity.app", 17893, true, "专属混合端口 :17893", "Antigravity --proxy-server=socks5://127.0.0.1:17893", "open -a Antigravity --args --proxy-server=socks5://127.0.0.1:17893"),
        seat("cursor", "CR", "Cursor", "AI 代码编辑器 (按需启用)", "Cursor.exe", "Cursor.app", 17894, false, "专属混合端口 :17894", "Cursor --proxy-server=socks5://127.0.0.1:17894", "open -a Cursor --args --proxy-server=socks5://127.0.0.1:17894"),
        seat("claude-desktop", "CD", "Claude Desktop", "Anthropic Claude 桌面客户端（路由）", "Claude.exe", "Claude.app", 17895, false, "独立端口 :17895 + 桌面路由", "Claude --proxy-server=http://127.0.0.1:17895", "open -a Claude --args --proxy-server=http://127.0.0.1:17895"),
        seat("chatgpt-desktop", "GD", "ChatGPT Desktop", "OpenAI ChatGPT / Codex 桌面客户端（路由）", "ChatGPT.exe", "ChatGPT.app", 17912, false, "独立端口 :17912 + 桌面路由", "chatgpt-desktop.exe --proxy-server=http://127.0.0.1:17912", "open -a ChatGPT --args --proxy-server=http://127.0.0.1:17912"),
        seat("gemini-desktop", "GE", "Gemini Desktop", "Google Gemini 桌面客户端（路由）", "Gemini.exe", "Gemini.app", 17913, false, "智能双模 :17913（Clash 进程热桥接 / 独立桌面容器直连）", "Gemini", "open -a Gemini"),
        seat("gemini-cli", "GM", "Gemini CLI", "Google Gemini 终端编码代理", "gemini.exe / node.exe", "gemini", 17896, false, "独立端口 :17896 + CLI 注入", "gemini", "gemini"),
        seat("grok-build", "GK", "Grok Build", "xAI Grok Build 编码代理", "grok.exe / node.exe", "grok", 17897, false, "独立端口 :17897 + CLI 注入", "grok", "grok"),
        seat("opencode", "OC", "OpenCode", "OpenCode 开源终端编码助手", "opencode.exe", "opencode", 17898, false, "独立端口 :17898 + CLI 注入", "opencode", "opencode"),
        seat("openclaw", "CW", "OpenClaw", "OpenClaw 自主智能体网关", "openclaw.exe / node.exe", "openclaw", 17899, false, "独立端口 :17899 + CLI 注入", "openclaw", "openclaw"),
        seat("hermes", "HM", "Hermes", "Hermes AI 代理与推理终端", "hermes.exe", "hermes", 17900, false, "独立端口 :17900 + CLI 注入", "hermes", "hermes"),
        seat("pi", "PI", "Pi", "Pi 轻量化终端编码代理", "pi.exe / node.exe", "pi", 17901, false, "独立端口 :17901 + CLI 注入", "pi", "pi"),
        seat("minimax-code", "MM", "MiniMax Code", "MiniMax 代码助手 CLI", "minimax.exe / node.exe", "minimax", 17902, false, "独立端口 :17902 + CLI 注入", "minimax", "minimax"),
        seat("kimi-code", "KM", "Kimi Code", "Moonshot Kimi Code CLI", "kimi.exe / node.exe", "kimi", 17903, false, "独立端口 :17903 + CLI 注入", "kimi", "kimi"),
        seat("deepseek-harness", "DS", "DeepSeek Harness", "DeepSeek Harness Agent CLI", "deepseek.exe / node.exe", "deepseek", 17904, false, "独立端口 :17904 + CLI 注入", "deepseek", "deepseek"),
        seat("oh-my-pi", "OP", "Oh My Pi", "Oh My Pi 增强代理框架", "omp.exe / node.exe", "omp", 17905, false, "独立端口 :17905 + CLI 注入", "omp", "omp"),
        seat("windsurf", "WS", "Windsurf", "Codeium Windsurf AI IDE", "Windsurf.exe", "Windsurf", 17906, false, "独立端口 :17906 + Settings 热接管", "windsurf", "Windsurf"),
        seat("kiro", "KR", "Kiro", "AWS Kiro Agentic AI IDE", "Kiro.exe", "Kiro", 17907, false, "独立端口 :17907 + Settings 热接管", "kiro", "Kiro"),
        seat("vscode-copilot", "VC", "VS Code Copilot", "VS Code & GitHub Copilot", "Code.exe", "Visual Studio Code", 17908, false, "独立端口 :17908 + Settings 热接管", "code", "Visual Studio Code"),
        seat("zed", "ZD", "Zed", "Zed 高性能 AI 编辑器", "Zed.exe", "Zed", 17909, false, "独立端口 :17909 + settings.json", "zed", "Zed"),
        seat("trae", "TR", "Trae", "ByteDance Trae AI IDE", "Trae.exe", "Trae", 17910, false, "独立端口 :17910 + Settings 热接管", "trae", "Trae"),
        seat("codebuddy", "CB", "CodeBuddy", "Tencent CodeBuddy IDE / CLI", "CodeBuddy.exe / codebuddy.exe", "CodeBuddy", 17911, false, "独立端口 :17911 + Settings & CLI", "codebuddy", "CodeBuddy"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webdav::WebDavSyncService;

    #[test]
    fn managed_account_secrets_are_encrypted_at_rest_and_redacted_in_dto() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = HubStateStore::new(Some(dir.path())).expect("store");
        let mut doc = store.load_or_create_default().expect("load default");

        let acct = ManagedAccount {
            id: "acct_test01".to_string(),
            platform: "antigravity".to_string(),
            email: "tester.vault@example.com".to_string(),
            display_name: Some("Tester".to_string()),
            label: Some("日区主号".to_string()),
            source: "rt".to_string(),
            refresh_token: Some("1//0gSUPER_SECRET_REFRESH_TOKEN_XYZ".to_string()),
            access_token: Some("ya29.SUPER_SECRET_ACCESS_TOKEN".to_string()),
            id_token: Some("eyJ.SUPER_SECRET_ID_TOKEN".to_string()),
            expiry_timestamp: 1_900_000_000,
            account_password: Some("P@ssw0rd!VerySecret99".to_string()),
            recovery_email: Some("backup.secret@outlook.com".to_string()),
            totp_secret: Some("JBSWY3DPEHPK3PXP".to_string()),
            bound_node_id: Some("direct-phy".to_string()),
            status: "valid".to_string(),
            ..ManagedAccount::default()
        };
        let mut acct = acct;
        acct.set_api_key_secret(Some("sk-ant-api03-SUPER_SECRET_KEY_999".to_string()));
        doc.accounts.push(acct);
        store.save(&doc).expect("save");

        let disk_raw = fs::read_to_string(store.state_path()).expect("read raw state.json");
        assert!(!disk_raw.contains("SUPER_SECRET_REFRESH_TOKEN_XYZ"));
        assert!(!disk_raw.contains("SUPER_SECRET_ACCESS_TOKEN"));
        assert!(!disk_raw.contains("SUPER_SECRET_ID_TOKEN"));
        assert!(!disk_raw.contains("P@ssw0rd!VerySecret99"));
        assert!(!disk_raw.contains("backup.secret@outlook.com"));
        assert!(!disk_raw.contains("JBSWY3DPEHPK3PXP"));
        assert!(!disk_raw.contains("SUPER_SECRET_KEY_999"));

        let reloaded = store.load_or_create_default().expect("reload");
        assert_eq!(reloaded.accounts.len(), 1);
        let a = &reloaded.accounts[0];
        assert_eq!(a.refresh_token.as_deref(), Some("1//0gSUPER_SECRET_REFRESH_TOKEN_XYZ"));
        assert_eq!(a.account_password.as_deref(), Some("P@ssw0rd!VerySecret99"));
        assert_eq!(a.recovery_email.as_deref(), Some("backup.secret@outlook.com"));
        assert_eq!(a.totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));
        assert_eq!(a.api_key_secret().as_deref(), Some("sk-ant-api03-SUPER_SECRET_KEY_999"));

        let dto = a.to_public_dto(Some("tester.vault@example.com"), None);
        assert!(dto.is_active);
        assert!(dto.has_refresh_token);
        assert!(dto.has_api_key);
        assert!(dto.has_password);
        assert!(dto.has_recovery_email);
        assert!(dto.has_totp);
        let dto_json = serde_json::to_string(&dto).expect("serialize dto");
        assert!(!dto_json.contains("SUPER_SECRET"));
        assert!(!dto_json.contains("P@ssw0rd"));
        assert!(!dto_json.contains("JBSWY3DPEHPK3PXP"));
        assert!(!dto_json.contains("SUPER_SECRET_KEY_999"));

        // WebDAV 默认不同步高敏账号凭据
        let enc_default = WebDavSyncService::encrypt_document(&reloaded, "sync-pass-1234").expect("enc");
        let dec_default = WebDavSyncService::decrypt_document(&enc_default, "sync-pass-1234").expect("dec");
        assert!(dec_default.accounts.is_empty());

        // 显式开启后随加密信封同步
        let mut opt_in = reloaded.clone();
        opt_in.preferences.web_dav_sync_accounts = true;
        let enc_opt = WebDavSyncService::encrypt_document(&opt_in, "sync-pass-1234").expect("enc opt");
        let dec_opt = WebDavSyncService::decrypt_document(&enc_opt, "sync-pass-1234").expect("dec opt");
        assert_eq!(dec_opt.accounts.len(), 1);
        assert_eq!(dec_opt.accounts[0].totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));
    }
}
