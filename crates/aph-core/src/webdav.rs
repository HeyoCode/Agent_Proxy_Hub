//! 跨机器 WebDAV 加密同步服务：
//! - PBKDF2-SHA256（100_000..=1_000_000 迭代）+ AES-256-GCM 端到端加密
//! - 与 .NET v0.8.x `agent-proxy-hub-webdav-v2` 信封格式 100% 互通
//! - 严格同主机同端口（或 HTTP:80 -> HTTPS:443）重定向守卫，防止 Basic 凭据跨站泄露

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::{DateTime, FixedOffset, Utc};
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, LOCATION, USER_AGENT};
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;
use thiserror::Error;
use url::Url;
use zeroize::Zeroizing;

use crate::models::{HubStateDocument, ProjectMetadata};

const FORMAT_V2: &str = "agent-proxy-hub-webdav-v2";
const DEFAULT_KDF_ITERATIONS: u32 = 100_000;
const MIN_KDF_ITERATIONS: u32 = 100_000;
const MAX_KDF_ITERATIONS: u32 = 1_000_000;
const MIN_ENCRYPT_PASSPHRASE_CHARS: usize = 12;
const MAX_WEBDAV_BACKUP_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum WebDavError {
    #[error("{0}")]
    InvalidInput(String),
    #[error("{0}")]
    InvalidData(String),
    #[error("网络请求失败: {0}")]
    Http(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EncryptedEnvelope {
    format: String,
    created_at: DateTime<FixedOffset>,
    kdf: String,
    iterations: u32,
    cipher: String,
    salt_base64: String,
    nonce_base64: String,
    tag_base64: String,
    ciphertext_base64: String,
}

#[derive(Debug, Clone)]
pub struct WebDavTestResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct WebDavPushResult {
    pub ok: bool,
    pub message: String,
    pub synced_at: Option<DateTime<FixedOffset>>,
}

#[derive(Debug, Clone)]
pub struct WebDavPullResult {
    pub ok: bool,
    pub message: String,
    pub restored: Option<HubStateDocument>,
}

pub struct WebDavSyncService;

impl WebDavSyncService {
    /// 加密状态文档为 v2 信封 JSON（剥离 WebDAV 自身密码与口令）
    pub fn encrypt_document(
        doc: &HubStateDocument,
        passphrase: &str,
    ) -> Result<String, WebDavError> {
        if passphrase.trim().is_empty() || passphrase.chars().count() < MIN_ENCRYPT_PASSPHRASE_CHARS
        {
            return Err(WebDavError::InvalidInput(format!(
                "同步加密口令长度至少 {MIN_ENCRYPT_PASSPHRASE_CHARS} 位，用于保护节点密码、订阅地址与账号凭据。"
            )));
        }

        let mut sanitized_pref = doc.preferences.to_redacted_copy();
        sanitized_pref.web_dav_password = None;
        sanitized_pref.web_dav_sync_passphrase = None;
        if !doc.preferences.web_dav_sync_accounts {
            sanitized_pref.agy_oauth_client_secret = None;
        } else {
            sanitized_pref.agy_oauth_client_secret = doc.preferences.agy_oauth_client_secret.clone();
        }

        let payload_doc = HubStateDocument {
            isolation: doc.isolation.clone(),
            nodes: doc.nodes.clone(),
            seats: doc.seats.clone(),
            instances: doc.instances.clone(),
            subscriptions: doc.subscriptions.clone(),
            accounts: if doc.preferences.web_dav_sync_accounts {
                doc.accounts.clone()
            } else {
                Vec::new()
            },
            custom_pricings: doc.custom_pricings.clone(),
            quota_settings: doc.quota_settings.clone(),
            preferences: sanitized_pref,
            host_api_port: doc.host_api_port,
        };

        let plaintext = serde_json::to_vec_pretty(&payload_doc)
            .map_err(|e| WebDavError::InvalidData(format!("序列化备份失败: {e}")))?;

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
            .map_err(|e| WebDavError::InvalidData(format!("初始化 AES-256-GCM 失败: {e}")))?;
        let ct_with_tag = cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_slice())
            .map_err(|e| WebDavError::InvalidData(format!("加密备份失败: {e}")))?;
        let ct_len = ct_with_tag.len() - 16;
        let (ciphertext, tag) = ct_with_tag.split_at(ct_len);

        let envelope = EncryptedEnvelope {
            format: FORMAT_V2.to_string(),
            created_at: Utc::now().fixed_offset(),
            kdf: "PBKDF2-SHA256".to_string(),
            iterations: DEFAULT_KDF_ITERATIONS,
            cipher: "AES-256-GCM".to_string(),
            salt_base64: BASE64.encode(salt),
            nonce_base64: BASE64.encode(nonce_bytes),
            tag_base64: BASE64.encode(tag),
            ciphertext_base64: BASE64.encode(ciphertext),
        };

        serde_json::to_string_pretty(&envelope)
            .map_err(|e| WebDavError::InvalidData(format!("序列化加密信封失败: {e}")))
    }

    /// 合并远端 WebDAV 拉取的账号池与本机账号池：
    /// 以远端列表为权威基线（支持跨设备增删同步），但对同一账号对比 Token 新鲜度
    /// （`expiry_timestamp` / `last_refreshed_at`），若本机刚完成 RT 轮换更新则保留本机较新凭据，
    /// 防止多设备同步时旧设备备份回滚新 Refresh Token 引发重放吊销。
    pub fn merge_accounts_prefer_fresher_tokens(
        local: &[crate::models::ManagedAccount],
        remote: &[crate::models::ManagedAccount],
    ) -> Vec<crate::models::ManagedAccount> {
        let is_placeholder = |email: &str| {
            let e = email.trim().to_ascii_lowercase();
            e.is_empty() || e.ends_with(".local")
        };
        let freshness_tuple = |a: &crate::models::ManagedAccount| -> (i64, i64, i64) {
            let ref_ts = a.last_refreshed_at.map(|t| t.timestamp()).unwrap_or(0);
            let sw_ts = a.last_switched_at.map(|t| t.timestamp()).unwrap_or(0);
            (a.expiry_timestamp, ref_ts, sw_ts)
        };

        let mut merged = Vec::with_capacity(remote.len());
        for rem in remote {
            let mut out = rem.clone();
            let matched_local = local.iter().find(|loc| {
                if loc.id == rem.id {
                    return true;
                }
                if rem.auth_mode.eq_ignore_ascii_case("api_key")
                    || loc.auth_mode.eq_ignore_ascii_case("api_key")
                {
                    return false;
                }
                if !loc.platform.eq_ignore_ascii_case(&rem.platform) {
                    return false;
                }
                let same_region = loc
                    .provider_meta
                    .get("region_edition")
                    .map(|s| s.to_ascii_lowercase())
                    == rem
                        .provider_meta
                        .get("region_edition")
                        .map(|s| s.to_ascii_lowercase());
                same_region
                    && !is_placeholder(&loc.email)
                    && !is_placeholder(&rem.email)
                    && loc.email.eq_ignore_ascii_case(&rem.email)
            });

            if let Some(loc) = matched_local {
                // 无论 Token 新旧及认证模式，若云端未记录会员到期时间且未显式清空，保留本机已设置的到期时间
                let rem_suppressed = out
                    .provider_meta
                    .get("membership_expires_suppressed")
                    .map(|s| s.trim() == "1")
                    .unwrap_or(false);
                if !rem_suppressed
                    && out
                        .membership_expires_at
                        .as_deref()
                        .is_none_or(|s| s.trim().is_empty())
                    && loc
                        .membership_expires_at
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                {
                    out.membership_expires_at = loc.membership_expires_at.clone();
                    out.provider_meta.remove("membership_expires_suppressed");
                }

                if !rem.auth_mode.eq_ignore_ascii_case("api_key") {
                    let loc_has_tok = loc
                        .refresh_token
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                        || loc
                            .access_token
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty());
                    let loc_fresher = loc_has_tok
                        && !loc.status.eq_ignore_ascii_case("revoked")
                        && !rem.status.eq_ignore_ascii_case("banned")
                        && {
                            let (l_exp, l_ref, _) = freshness_tuple(loc);
                            let (r_exp, r_ref, _) = freshness_tuple(rem);
                            l_exp > r_exp + 30
                                || (l_exp >= r_exp && l_ref > r_ref + 30)
                        };
                    if loc_fresher {
                        if loc.refresh_token.is_some() {
                            out.refresh_token = loc.refresh_token.clone();
                        }
                        if loc.access_token.is_some() {
                            out.access_token = loc.access_token.clone();
                        }
                        if loc.id_token.is_some() {
                            out.id_token = loc.id_token.clone();
                        }
                        if loc.expiry_timestamp > 0 {
                            out.expiry_timestamp = loc.expiry_timestamp;
                        }
                        if loc.last_refreshed_at > out.last_refreshed_at {
                            out.last_refreshed_at = loc.last_refreshed_at;
                        }
                        if let Some(ref lq) = loc.quota {
                            let lq_ts = lq.fetched_at.map(|t| t.timestamp()).unwrap_or(0);
                            let rq_ts = out
                                .quota
                                .as_ref()
                                .and_then(|q| q.fetched_at)
                                .map(|t| t.timestamp())
                                .unwrap_or(0);
                            if lq_ts >= rq_ts {
                                out.quota = Some(lq.clone());
                            }
                        }
                        if out.status.eq_ignore_ascii_case("revoked")
                            && loc.status.eq_ignore_ascii_case("valid")
                        {
                            out.status = "valid".to_string();
                            out.last_error = None;
                        }
                    }
                }
            }
            merged.push(out);
        }
        merged
    }

    /// 解密 v2 信封 JSON
    pub fn decrypt_document(
        encrypted_payload: &str,
        passphrase: &str,
    ) -> Result<HubStateDocument, WebDavError> {
        if passphrase.trim().is_empty() {
            return Err(WebDavError::InvalidInput("请输入同步解密口令。".to_string()));
        }

        let envelope: EncryptedEnvelope = serde_json::from_str(encrypted_payload)
            .map_err(|_| WebDavError::InvalidData("无效的 WebDAV 加密备份格式。".to_string()))?;

        if envelope.format != FORMAT_V2 {
            return Err(WebDavError::InvalidData(format!(
                "不支持的备份版本: {}",
                envelope.format
            )));
        }
        if envelope.iterations < MIN_KDF_ITERATIONS || envelope.iterations > MAX_KDF_ITERATIONS {
            return Err(WebDavError::InvalidData(format!(
                "非法或不受信任的 KDF 迭代次数: {}（允许范围 {}~{}）",
                envelope.iterations, MIN_KDF_ITERATIONS, MAX_KDF_ITERATIONS
            )));
        }

        let salt = BASE64
            .decode(&envelope.salt_base64)
            .map_err(|_| WebDavError::InvalidData("加密信封 Salt 解码失败。".to_string()))?;
        let nonce_bytes = BASE64
            .decode(&envelope.nonce_base64)
            .map_err(|_| WebDavError::InvalidData("加密信封 Nonce 解码失败。".to_string()))?;
        let tag = BASE64
            .decode(&envelope.tag_base64)
            .map_err(|_| WebDavError::InvalidData("加密信封 Tag 解码失败。".to_string()))?;
        let ciphertext = BASE64
            .decode(&envelope.ciphertext_base64)
            .map_err(|_| WebDavError::InvalidData("加密信封密文解码失败。".to_string()))?;

        if salt.len() < 16 || nonce_bytes.len() != 12 || tag.len() != 16 {
            return Err(WebDavError::InvalidData(
                "加密信封参数长度非法。".to_string(),
            ));
        }

        let mut key = Zeroizing::new([0u8; 32]);
        pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), &salt, envelope.iterations, &mut *key);

        let mut ct_with_tag = Vec::with_capacity(ciphertext.len() + tag.len());
        ct_with_tag.extend_from_slice(&ciphertext);
        ct_with_tag.extend_from_slice(&tag);

        let cipher = Aes256Gcm::new_from_slice(&*key)
            .map_err(|e| WebDavError::InvalidData(format!("初始化解密器失败: {e}")))?;
        let plaintext = cipher
            .decrypt(Nonce::from_slice(&nonce_bytes), ct_with_tag.as_slice())
            .map_err(|_| {
                WebDavError::InvalidData(
                    "解密失败：同步加密口令不正确或云端备份已损坏。".to_string(),
                )
            })?;

        serde_json::from_slice::<HubStateDocument>(&plaintext)
            .map_err(|e| WebDavError::InvalidData(format!("解密后配置反序列化失败: {e}")))
    }

    pub async fn test_connection(
        web_dav_url: &str,
        username: Option<&str>,
        password: Option<&str>,
    ) -> WebDavTestResult {
        let base_dir = match normalize_base_url(web_dav_url) {
            Ok(u) => u,
            Err(e) => {
                return WebDavTestResult {
                    ok: false,
                    message: format!("WebDAV 连接异常: {e}"),
                }
            }
        };
        let client = match create_client() {
            Ok(c) => c,
            Err(e) => {
                return WebDavTestResult {
                    ok: false,
                    message: format!("WebDAV 连接异常: {e}"),
                }
            }
        };
        let auth = build_basic_auth(username, password);
        let propfind = Method::from_bytes(b"PROPFIND").unwrap();

        let resp = match send_with_same_host_redirect(
            &client,
            propfind,
            &base_dir,
            auth.as_deref(),
            Some(("Depth", "0")),
            None,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                return WebDavTestResult {
                    ok: false,
                    message: format!("WebDAV 连接异常: {e}"),
                }
            }
        };

        let status = resp.status();
        if status == StatusCode::METHOD_NOT_ALLOWED || status == StatusCode::NOT_IMPLEMENTED {
            match send_with_same_host_redirect(
                &client,
                Method::OPTIONS,
                &base_dir,
                auth.as_deref(),
                None,
                None,
            )
            .await
            {
                Ok(opt_resp) => {
                    let s = opt_resp.status();
                    if s.is_success() {
                        return WebDavTestResult {
                            ok: true,
                            message: format!("WebDAV 连通正常 ({})", s.as_u16()),
                        };
                    }
                    return WebDavTestResult {
                        ok: false,
                        message: format!("WebDAV 返回 HTTP {}", s.as_u16()),
                    };
                }
                Err(e) => {
                    return WebDavTestResult {
                        ok: false,
                        message: format!("WebDAV 连接异常: {e}"),
                    }
                }
            }
        }

        if status.is_success() || status.as_u16() == 207 {
            return WebDavTestResult {
                ok: true,
                message: format!("WebDAV 认证与目录可达 ({})", status.as_u16()),
            };
        }

        WebDavTestResult {
            ok: false,
            message: format!(
                "WebDAV 连接失败: HTTP {} {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            ),
        }
    }

    pub async fn push_backup(
        doc: &HubStateDocument,
        web_dav_url: &str,
        username: Option<&str>,
        password: Option<&str>,
        passphrase: &str,
    ) -> WebDavPushResult {
        let base_dir = match normalize_base_url(web_dav_url) {
            Ok(u) => u,
            Err(e) => {
                return WebDavPushResult {
                    ok: false,
                    message: format!("上传 WebDAV 异常: {e}"),
                    synced_at: None,
                }
            }
        };
        let encrypted = match Self::encrypt_document(doc, passphrase) {
            Ok(s) => s,
            Err(e) => {
                return WebDavPushResult {
                    ok: false,
                    message: format!("上传 WebDAV 异常: {e}"),
                    synced_at: None,
                }
            }
        };
        let client = match create_client() {
            Ok(c) => c,
            Err(e) => {
                return WebDavPushResult {
                    ok: false,
                    message: format!("上传 WebDAV 异常: {e}"),
                    synced_at: None,
                }
            }
        };
        let auth = build_basic_auth(username, password);
        let folder_url = format!("{base_dir}agent-proxy-hub/");
        let file_url = format!("{folder_url}backup-latest.enc.json");

        // 尝试 MKCOL 确保子目录存在（405 表示已存在属正常）
        let mkcol = Method::from_bytes(b"MKCOL").unwrap();
        let _ = send_with_same_host_redirect(
            &client,
            mkcol,
            &folder_url,
            auth.as_deref(),
            None,
            None,
        )
        .await;

        match send_with_same_host_redirect(
            &client,
            Method::PUT,
            &file_url,
            auth.as_deref(),
            None,
            Some(encrypted.into_bytes()),
        )
        .await
        {
            Ok(resp) => {
                let status = resp.status();
                if !status.is_success() {
                    return WebDavPushResult {
                        ok: false,
                        message: format!(
                            "上传 WebDAV 失败: HTTP {} {}",
                            status.as_u16(),
                            status.canonical_reason().unwrap_or("")
                        ),
                        synced_at: None,
                    };
                }
                let synced_at = Utc::now().fixed_offset();
                WebDavPushResult {
                    ok: true,
                    message: format!(
                        "已通过 AES-256-GCM 加密上传 {} 条节点、{} 席位与 {} 个多开实例到云端",
                        doc.nodes.len(),
                        doc.seats.len(),
                        doc.instances.len()
                    ),
                    synced_at: Some(synced_at),
                }
            }
            Err(e) => WebDavPushResult {
                ok: false,
                message: format!("上传 WebDAV 异常: {e}"),
                synced_at: None,
            },
        }
    }

    pub async fn pull_backup(
        web_dav_url: &str,
        username: Option<&str>,
        password: Option<&str>,
        passphrase: &str,
    ) -> WebDavPullResult {
        let base_dir = match normalize_base_url(web_dav_url) {
            Ok(u) => u,
            Err(e) => {
                return WebDavPullResult {
                    ok: false,
                    message: format!("拉取/解密 WebDAV 备份失败: {e}"),
                    restored: None,
                }
            }
        };
        let client = match create_client() {
            Ok(c) => c,
            Err(e) => {
                return WebDavPullResult {
                    ok: false,
                    message: format!("拉取/解密 WebDAV 备份失败: {e}"),
                    restored: None,
                }
            }
        };
        let auth = build_basic_auth(username, password);
        let file_url = format!("{base_dir}agent-proxy-hub/backup-latest.enc.json");

        let resp = match send_with_same_host_redirect(
            &client,
            Method::GET,
            &file_url,
            auth.as_deref(),
            None,
            None,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                return WebDavPullResult {
                    ok: false,
                    message: format!("拉取/解密 WebDAV 备份失败: {e}"),
                    restored: None,
                }
            }
        };

        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            return WebDavPullResult {
                ok: false,
                message: "WebDAV 云端尚未找到 backup-latest.enc.json，请先在原设备点击「加密上传」。"
                    .to_string(),
                restored: None,
            };
        }
        if !status.is_success() {
            return WebDavPullResult {
                ok: false,
                message: format!(
                    "下载 WebDAV 备份失败: HTTP {} {}",
                    status.as_u16(),
                    status.canonical_reason().unwrap_or("")
                ),
                restored: None,
            };
        }

        let raw = match read_response_text_limited(resp, MAX_WEBDAV_BACKUP_BYTES).await {
            Ok(t) => t,
            Err(e) => {
                return WebDavPullResult {
                    ok: false,
                    message: format!("拉取/解密 WebDAV 备份失败: {e}"),
                    restored: None,
                }
            }
        };

        match Self::decrypt_document(&raw, passphrase) {
            Ok(restored) => WebDavPullResult {
                ok: true,
                message: format!(
                    "已解密恢复 {} 条线路、{} 个席位与 {} 个实例",
                    restored.nodes.len(),
                    restored.seats.len(),
                    restored.instances.len()
                ),
                restored: Some(restored),
            },
            Err(e) => WebDavPullResult {
                ok: false,
                message: format!("拉取/解密 WebDAV 备份失败: {e}"),
                restored: None,
            },
        }
    }

    /// 校验 WebDAV 服务端 URL（公网强制 HTTPS，仅局域网私有/环回地址允许明文 HTTP）
    pub fn validate_webdav_url(raw: &str) -> Result<String, WebDavError> {
        normalize_base_url(raw)
    }

    /// 净化从远端 WebDAV 拉取的状态文档，强制剥离宿主机任意命令与外部二进制路径字段（防供应链/远端 RCE）：
    /// - 保留本机 `isolation.custom_sing_box_path`；
    /// - 保留本机各席位的 `custom_executable_path`、`launch_command_win`、`launch_command_mac`；
    /// - 限制多开实例 `profile_dir` 落在 `profiles_root` 内，且保留本机同 ID 实例的 `working_directory` 与 `extra_args`（新实例置空）；
    /// - 保留本机 `quota_settings.seat_rules[*].external_command`（远端新增规则一律剥离 `external_command`）。
    pub fn sanitize_restored_document_for_local(
        local: &HubStateDocument,
        mut restored: HubStateDocument,
        profiles_root: &Path,
    ) -> HubStateDocument {
        restored.isolation.custom_sing_box_path = local.isolation.custom_sing_box_path.clone();

        for seat in &mut restored.seats {
            if let Some(local_seat) = local
                .seats
                .iter()
                .find(|s| s.id.eq_ignore_ascii_case(&seat.id))
            {
                seat.custom_executable_path = local_seat.custom_executable_path.clone();
                seat.launch_command_win = local_seat.launch_command_win.clone();
                seat.launch_command_mac = local_seat.launch_command_mac.clone();
            } else {
                seat.custom_executable_path = None;
                seat.launch_command_win = None;
                seat.launch_command_mac = None;
            }
        }

        for inst in &mut restored.instances {
            let safe_id: String = inst
                .id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            let fallback_profile = profiles_root
                .join(if safe_id.is_empty() { "inst" } else { &safe_id })
                .to_string_lossy()
                .to_string();
            let incoming_profile = Path::new(inst.profile_dir.trim());
            let has_parent_traversal = incoming_profile
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir));
            if inst.profile_dir.trim().is_empty()
                || has_parent_traversal
                || !incoming_profile.starts_with(profiles_root)
            {
                inst.profile_dir = fallback_profile;
            }

            if let Some(local_inst) = local.instances.iter().find(|i| i.id == inst.id) {
                inst.working_directory = local_inst.working_directory.clone();
                inst.extra_args = local_inst.extra_args.clone();
            } else {
                inst.working_directory = None;
                inst.extra_args = None;
            }
        }

        for (seat_id, rule) in &mut restored.quota_settings.seat_rules {
            rule.external_command = local
                .quota_settings
                .get_seat_rule(seat_id)
                .and_then(|r| r.external_command.clone());
        }

        restored
    }
}

fn is_loopback_or_private_lan_host(host: &str) -> bool {
    let clean = host.trim().trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    if clean == "localhost"
        || clean.ends_with(".localhost")
        || clean.ends_with(".local")
        || clean.ends_with(".lan")
    {
        return true;
    }
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                v4.is_loopback() || v4.is_private() || v4.is_link_local()
            }
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
                    || v6
                        .to_ipv4_mapped()
                        .is_some_and(|v4| v4.is_loopback() || v4.is_private() || v4.is_link_local())
            }
        };
    }
    false
}

async fn read_response_text_limited(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, WebDavError> {
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(WebDavError::InvalidData(format!(
                "WebDAV 备份体积超出 {} MB 安全上限",
                max_bytes / (1024 * 1024)
            )));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| WebDavError::Http(e.to_string()))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(WebDavError::InvalidData(format!(
                "WebDAV 备份体积超出 {} MB 安全上限，已中止下载",
                max_bytes / (1024 * 1024)
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|e| WebDavError::InvalidData(format!("WebDAV 备份不是有效 UTF-8: {e}")))
}

fn normalize_base_url(raw: &str) -> Result<String, WebDavError> {
    let parsed = Url::parse(raw.trim()).map_err(|_| {
        WebDavError::InvalidInput("WebDAV 地址必须是合法的 http:// 或 https:// URL。".to_string())
    })?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(WebDavError::InvalidInput(
            "WebDAV 地址必须是合法的 http:// 或 https:// URL。".to_string(),
        ));
    }
    if parsed.scheme() == "http" {
        let host = parsed.host_str().unwrap_or("");
        if !is_loopback_or_private_lan_host(host) {
            return Err(WebDavError::InvalidInput(
                "公网 WebDAV 地址必须使用 https:// 加密传输以防 Basic 账号密码明文泄露（仅局域网 NAS 或本机环回允许 http://）。".to_string(),
            ));
        }
    }
    let mut s = parsed.to_string();
    if !s.ends_with('/') {
        s.push('/');
    }
    Ok(s)
}

fn build_basic_auth(username: Option<&str>, password: Option<&str>) -> Option<String> {
    let user = username?.trim();
    if user.is_empty() {
        return None;
    }
    let raw = format!("{user}:{}", password.unwrap_or(""));
    Some(format!("Basic {}", BASE64.encode(raw.as_bytes())))
}

fn create_client() -> Result<Client, WebDavError> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(25))
        .no_proxy()
        .build()
        .map_err(|e| WebDavError::Http(e.to_string()))
}

/// 判断重定向目标是否满足同主机同端口，或同主机 HTTP(80) -> HTTPS(443) 升级
pub fn is_safe_same_host_redirect(base: &Url, resolved: &Url) -> bool {
    let same_host = match (base.host_str(), resolved.host_str()) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    };
    if !same_host {
        return false;
    }
    let same_origin = base.scheme() == resolved.scheme()
        && base.port_or_known_default() == resolved.port_or_known_default();
    let safe_upgrade = base.scheme() == "http"
        && resolved.scheme() == "https"
        && base.port().is_none()
        && resolved.port().is_none();
    same_origin || safe_upgrade
}

async fn send_with_same_host_redirect(
    client: &Client,
    initial_method: Method,
    initial_url: &str,
    auth: Option<&str>,
    extra_header: Option<(&str, &str)>,
    body: Option<Vec<u8>>,
) -> Result<reqwest::Response, WebDavError> {
    let mut current_url =
        Url::parse(initial_url).map_err(|e| WebDavError::InvalidInput(e.to_string()))?;
    let mut current_method = initial_method;
    let mut current_body = body;

    for hop in 0..4 {
        let mut req = client
            .request(current_method.clone(), current_url.clone())
            .header(USER_AGENT, format!("AgentProxyHub/{}", ProjectMetadata::VERSION));
        if let Some(a) = auth {
            req = req.header(AUTHORIZATION, a);
        }
        if let Some((hk, hv)) = extra_header {
            req = req.header(hk, hv);
        }
        if let Some(ref payload) = current_body {
            req = req
                .header(CONTENT_TYPE, "application/json; charset=utf-8")
                .body(payload.clone());
        }

        let resp = req.send().await.map_err(|e| WebDavError::Http(e.to_string()))?;
        let code = resp.status().as_u16();
        if !matches!(code, 301 | 302 | 303 | 307 | 308) || hop == 3 {
            return Ok(resp);
        }

        let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) else {
            return Ok(resp);
        };
        let Ok(resolved) = current_url.join(loc) else {
            return Ok(resp);
        };
        if !is_safe_same_host_redirect(&current_url, &resolved) {
            return Ok(resp);
        }

        if code == 303 {
            current_method = Method::GET;
            current_body = None;
        }
        current_url = resolved;
    }

    Err(WebDavError::Http("WebDAV 重定向次数过多".to_string()))
}
