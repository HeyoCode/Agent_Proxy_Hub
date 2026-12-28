use aph_core::*;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use std::collections::HashMap;
use std::fs;
use tempfile::TempDir;

#[test]
fn vault_encrypt_decrypt_roundtrip_and_binary_layout() {
    let dir = TempDir::new().unwrap();
    let vault = CredentialVault::new(dir.path()).unwrap();

    let secret = "super-secret-密码-!@#$%";
    let enc = vault.protect(secret).unwrap();
    assert!(CredentialVault::is_encrypted(&enc));
    assert_ne!(enc, secret);

    // 验证密文二进制布局严格为 nonce12 || tag16 || ciphertext
    let raw = BASE64.decode(&enc[CIPHER_PREFIX.len()..]).unwrap();
    assert_eq!(raw.len(), 12 + 16 + secret.as_bytes().len());

    // Windows 下确认 .vault.key 以 DPV1 魔数封装
    let key_bytes = fs::read(vault.key_path()).unwrap();
    #[cfg(windows)]
    assert_eq!(&key_bytes[..4], b"DPV1");
    #[cfg(not(windows))]
    assert_eq!(key_bytes.len(), 32);

    // 用新的 Vault 实例从磁盘重新解封并解密
    let vault2 = CredentialVault::new(dir.path()).unwrap();
    assert_eq!(vault2.unprotect(&enc), secret);
    // 幂等加密：密文不再二次加密
    assert_eq!(vault2.protect(&enc).unwrap(), enc);
}

#[test]
fn vault_fail_closed_on_corrupted_dpv1_blob() {
    let dir = TempDir::new().unwrap();
    let key_path = dir.path().join(".vault.key");
    // 写入合法 DPV1 魔数但无法解封的损坏 DPAPI 载荷
    fs::write(&key_path, b"DPV1corrupted-dpapi-payload-bytes").unwrap();

    let vault = CredentialVault::new(dir.path()).unwrap();
    let err = vault.protect("test-secret").unwrap_err();
    assert!(
        err.to_string().contains("DPAPI"),
        "预期拒绝自动轮换并包含 DPAPI 说明，实际: {err}"
    );
    // 原损坏文件未被静默覆盖
    assert_eq!(
        fs::read(&key_path).unwrap(),
        b"DPV1corrupted-dpapi-payload-bytes"
    );
}

#[test]
fn vault_backs_up_non_dpapi_corrupt_key_before_rotation() {
    let dir = TempDir::new().unwrap();
    let key_path = dir.path().join(".vault.key");
    fs::write(&key_path, b"short-bad-key").unwrap();

    let vault = CredentialVault::new(dir.path()).unwrap();
    let enc = vault.protect("hello").unwrap();
    assert_eq!(vault.unprotect(&enc), "hello");

    let has_bak = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
    assert!(has_bak, "损坏的非 DPAPI 密钥必须先留存备份再轮换");
}

#[test]
fn state_store_creates_22_seats_and_migrates_plaintext_secrets() {
    let dir = TempDir::new().unwrap();
    let store = HubStateStore::new(Some(dir.path())).unwrap();

    // 1. 首次创建应包含全部 23 个席位与直出节点
    let initial = store.load_or_create_default().unwrap();
    assert_eq!(initial.seats.len(), 23);
    assert_eq!(initial.nodes.len(), 1);
    assert_eq!(initial.nodes[0].protocol, ProxyProtocol::DIRECT_PHYSICAL);

    // 2. 模拟旧版明文 state.json（包含 VLESS UUID、大小写混合 Extra、订阅、WebDAV、API Key）
    let mut legacy = initial.clone();
    let mut extra = HashMap::new();
    extra.insert("OBFS-PASSWORD".to_string(), "my-obfs-pw".to_string());
    extra.insert("sni".to_string(), "example.com".to_string());
    legacy.nodes.push(ProxyNode {
        id: "vless-1".to_string(),
        name: "美西 VLESS".to_string(),
        protocol: ProxyProtocol::VLESS,
        host: "us.example.com".to_string(),
        port: 443,
        username: Some("11111111-2222-3333-4444-555555555555".to_string()),
        password: Some("node-pass-123".to_string()),
        extra: Some(extra),
        ..ProxyNode::default()
    });
    legacy.subscriptions.push(SubscriptionSource {
        id: "sub_test".to_string(),
        name: "测试订阅".to_string(),
        url: "https://sub.example.com/api?token=rawsecret".to_string(),
        proxy_url: Some("http://u:p@127.0.0.1:7890".to_string()),
        ..SubscriptionSource::default()
    });
    legacy.preferences.web_dav_password = Some("wd-pass".to_string());
    legacy.preferences.web_dav_sync_passphrase = Some("sync-pass-1234".to_string());
    legacy.isolation.ipqs_api_key = Some("ipqs-key-abc".to_string());
    legacy.isolation.ip_api_is_key = Some("ipapi-key-xyz".to_string());

    // 直接写明文 JSON 到磁盘模拟旧版升级场景
    fs::write(
        store.state_path(),
        serde_json::to_string_pretty(&legacy).unwrap(),
    )
    .unwrap();

    // 重新加载：应自动加密迁移并回写磁盘，同时内存中返回明文
    let loaded = store.load_or_create_default().unwrap();
    let vless = loaded.nodes.iter().find(|n| n.id == "vless-1").unwrap();
    assert_eq!(
        vless.username.as_deref(),
        Some("11111111-2222-3333-4444-555555555555")
    );
    assert_eq!(vless.password.as_deref(), Some("node-pass-123"));
    assert_eq!(
        vless.extra.as_ref().unwrap().get("OBFS-PASSWORD").map(String::as_str),
        Some("my-obfs-pw")
    );
    assert_eq!(loaded.preferences.web_dav_password.as_deref(), Some("wd-pass"));
    assert_eq!(loaded.isolation.ipqs_api_key.as_deref(), Some("ipqs-key-abc"));

    // 检查磁盘上的 state.json 绝不包含任何明文密钥
    let raw_disk = fs::read_to_string(store.state_path()).unwrap();
    for secret in [
        "11111111-2222-3333-4444-555555555555",
        "node-pass-123",
        "my-obfs-pw",
        "rawsecret",
        "wd-pass",
        "sync-pass-1234",
        "ipqs-key-abc",
        "ipapi-key-xyz",
    ] {
        assert!(!raw_disk.contains(secret), "磁盘 state.json 意外泄露明文: {secret}");
    }
    assert!(raw_disk.contains("enc:v1:"));
}

#[test]
fn state_store_backs_up_corrupt_json_and_recovers() {
    let dir = TempDir::new().unwrap();
    let store = HubStateStore::new(Some(dir.path())).unwrap();
    fs::write(store.state_path(), "{corrupt json!!!").unwrap();

    let recovered = store.load_or_create_default().unwrap();
    assert_eq!(recovered.seats.len(), 23);

    let has_bak = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().contains("state.json.corrupt-"));
    assert!(has_bak, "损坏的 state.json 必须生成 .corrupt-*.bak 备份");
}

#[test]
fn proxy_node_serialization_redaction_and_info_entry() {
    let mut extra = HashMap::new();
    extra.insert("private_key".to_string(), "wg-secret-key".to_string());
    extra.insert("alpn".to_string(), "h3".to_string());

    let node = ProxyNode {
        id: "hy2-1".to_string(),
        name: "剩余流量：282.58 GB".to_string(),
        protocol: ProxyProtocol::HYSTERIA2,
        host: "JP.Example.COM".to_string(),
        port: 8443,
        password: Some("hy2-pass".to_string()),
        extra: Some(extra),
        ..ProxyNode::default()
    };

    assert!(node.requires_sidecar_engine());
    assert_eq!(node.engine_kind(), "sing-box");
    assert!(node.is_info_entry());

    // 序列化 JSON 应包含前端依赖的计算字段
    let val = serde_json::to_value(&node).unwrap();
    assert_eq!(val["protocol"], "HYSTERIA2");
    assert_eq!(val["requiresSidecarEngine"], true);
    assert_eq!(val["engineKind"], "sing-box");
    assert_eq!(val["isInfoEntry"], true);
    assert!(val["fingerprint"].as_str().unwrap().starts_with("HYSTERIA2|jp.example.com|8443|"));

    // 脱敏副本不得包含密码与私钥明文
    let redacted = node.to_redacted_copy();
    assert!(redacted.password.is_none());
    assert!(redacted.has_credential);
    assert_eq!(
        redacted.extra.as_ref().unwrap().get("private_key").map(String::as_str),
        Some("••••••••")
    );
    assert_eq!(
        redacted.extra.as_ref().unwrap().get("alpn").map(String::as_str),
        Some("h3")
    );

    // ConfigSnapshotHash 长度应为 16 位小写十六进制且稳定
    let h1 = node.config_snapshot_hash();
    assert_eq!(h1.len(), 16);
    assert_eq!(h1, node.config_snapshot_hash());
}

#[test]
fn webdav_encrypt_decrypt_and_guards() {
    let mut doc = create_default_document();
    doc.preferences.web_dav_password = Some("should-be-stripped".to_string());
    doc.preferences.web_dav_sync_passphrase = Some("sync-secret-9999".to_string());
    doc.quota_settings.daily_budget_usd = 12.5;
    doc.quota_settings.enable_claude_oauth_quota = true;

    // 口令太短拒绝
    assert!(WebDavSyncService::encrypt_document(&doc, "123").is_err());

    let enc = WebDavSyncService::encrypt_document(&doc, "sync-secret-9999").unwrap();
    assert!(!enc.contains("should-be-stripped"));

    // 错误口令拒绝
    assert!(WebDavSyncService::decrypt_document(&enc, "wrong-pass").is_err());

    // 正常解密还原 QuotaSettings 且不携带 WebDAV 自身密码
    let restored = WebDavSyncService::decrypt_document(&enc, "sync-secret-9999").unwrap();
    assert_eq!(restored.quota_settings.daily_budget_usd, 12.5);
    assert!(restored.quota_settings.enable_claude_oauth_quota);
    assert!(restored.preferences.web_dav_password.is_none());
    assert!(restored.preferences.web_dav_sync_passphrase.is_none());

    // 篡改迭代次数越界应被拒绝
    let low_iter = enc.replace("100000", "1000");
    assert!(WebDavSyncService::decrypt_document(&low_iter, "sync-secret-9999").is_err());
    let high_iter = enc.replace("100000", "5000000");
    assert!(WebDavSyncService::decrypt_document(&high_iter, "sync-secret-9999").is_err());

    // 同主机重定向守卫测试
    let base = url::Url::parse("http://dav.example.com/dav/").unwrap();
    assert!(is_safe_same_host_redirect(
        &base,
        &url::Url::parse("https://dav.example.com/dav/").unwrap()
    ));
    assert!(!is_safe_same_host_redirect(
        &base,
        &url::Url::parse("https://evil.example.com/dav/").unwrap()
    ));
    assert!(!is_safe_same_host_redirect(
        &base,
        &url::Url::parse("http://dav.example.com:8443/dav/").unwrap()
    ));
}

#[test]
fn event_logger_redaction_and_ring_buffer() {
    let dir = TempDir::new().unwrap();
    let logger = HubEventLogger::new(Some(dir.path()));

    let raw = "auth Bearer sk-abc123 Basic dXNlcjpwYXNz trojan://mysecret@hk.host:443 vless://uuid-123@us.host:443 http://user:pass@1.2.3.4:8080/sub?token=xyz&key=999 enc:v1:AAAA==\r\nFAKE [ERROR] injected";
    logger.info("TEST", raw);

    let logs = logger.query(Some("INFO"), None, 10);
    assert_eq!(logs.len(), 1);
    let msg = &logs[0].message;
    assert!(!msg.contains("sk-abc123"));
    assert!(!msg.contains("dXNlcjpwYXNz"));
    assert!(!msg.contains("mysecret"));
    assert!(!msg.contains("uuid-123"));
    assert!(!msg.contains("user:pass"));
    assert!(!msg.contains("xyz"));
    assert!(!msg.contains("999"));
    assert!(!msg.contains("AAAA=="));
    assert!(!msg.contains('\n'));
    assert!(!msg.contains('\r'));

    // 重新实例应从磁盘预加载日志
    let logger2 = HubEventLogger::new(Some(dir.path()));
    assert_eq!(logger2.query(None, Some("TEST"), 10).len(), 1);
}

#[test]
fn maintenance_cleanup_preserves_active_backups_and_profiles() {
    let dir = TempDir::new().unwrap();
    let hub = dir.path().join(".agent-proxy-hub");
    fs::create_dir_all(hub.join("takeover-backups")).unwrap();
    fs::create_dir_all(hub.join("profiles/cursor/work")).unwrap();

    fs::write(hub.join("state.json"), "{}").unwrap();
    fs::write(hub.join("stale.tmp"), "12345").unwrap();
    fs::write(hub.join("profiles/cursor/work/keep.tmp"), "must-keep").unwrap();
    fs::write(hub.join("takeover-backups/agy-ide.backup.json"), "active-agy").unwrap();
    fs::write(hub.join("takeover-backups/agy-run-launch.ps1.bak"), "active-ps1").unwrap();
    fs::write(hub.join("takeover-backups/cursor.backup.json"), "inactive-cursor").unwrap();

    let svc = StorageMaintenanceService::new(Some(dir.path()));
    let result = svc.cleanup_redundant_files(&["agy".to_string()]);
    assert_eq!(result.removed_files, 2);
    assert!(hub.join("state.json").exists());
    assert!(hub.join("profiles/cursor/work/keep.tmp").exists());
    assert!(hub.join("takeover-backups/agy-ide.backup.json").exists());
    assert!(hub.join("takeover-backups/agy-run-launch.ps1.bak").exists());
    assert!(!hub.join("stale.tmp").exists());
    assert!(!hub.join("takeover-backups/cursor.backup.json").exists());
}

#[test]
fn updater_release_parsing_and_security_allowlist() {
    let json = r#"{
        "tag_name": "v2.1.0",
        "html_url": "https://github.com/HeyoCode/Agent_Proxy_Hub/releases/tag/v2.1.0",
        "published_at": "2026-12-01T00:00:00Z",
        "body": "Release notes",
        "assets": [
            {
                "name": "AgentProxyHub-Setup-2.1.0-win-x64-standalone.exe",
                "browser_download_url": "https://github.com/HeyoCode/Agent_Proxy_Hub/releases/download/v2.1.0/AgentProxyHub-Setup-2.1.0-win-x64-standalone.exe",
                "size": 50000000
            },
            {
                "name": "AgentProxyHub-Setup-2.1.0-win-x64.exe",
                "browser_download_url": "https://github.com/HeyoCode/Agent_Proxy_Hub/releases/download/v2.1.0/AgentProxyHub-Setup-2.1.0-win-x64.exe",
                "size": 8000000
            },
            {
                "name": "SHA256SUMS.txt",
                "browser_download_url": "https://github.com/HeyoCode/Agent_Proxy_Hub/releases/download/v2.1.0/SHA256SUMS.txt",
                "size": 256
            }
        ]
    }"#;

    let report = parse_release_json(json, "2.0.0-alpha.1", true, false);
    assert!(report.ok);
    assert!(report.has_update);
    assert_eq!(report.asset_name.as_deref(), Some("AgentProxyHub-Setup-2.1.0-win-x64.exe"));
    assert!(report.can_one_click_upgrade);

    // 域名白名单测试
    assert!(is_trusted_github_download_url(
        "https://github.com/HeyoCode/Agent_Proxy_Hub/releases/download/v2.1.0/app.exe"
    ));
    assert!(is_trusted_github_download_url(
        "https://objects.githubusercontent.com/github-production-release-asset/123"
    ));
    assert!(!is_trusted_github_download_url(
        "https://github.com/OtherUser/EvilRepo/releases/download/v1.0/app.exe"
    ));
    assert!(!is_trusted_github_download_url(
        "http://objects.githubusercontent.com/insecure"
    ));

    // SHA256SUMS 解析测试
    let sha = "a".repeat(64);
    let sums = format!("{sha}  *AgentProxyHub-Setup-2.1.0-win-x64.exe\n");
    assert_eq!(
        parse_expected_sha256(&sums, "AgentProxyHub-Setup-2.1.0-win-x64.exe").as_deref(),
        Some(sha.as_str())
    );
}

#[test]
fn webdav_multi_platform_phase1_to_phase4_roundtrip_and_zero_plaintext() {
    let dir = TempDir::new().unwrap();
    let store = HubStateStore::new(Some(dir.path())).unwrap();
    let mut doc = store.load_or_create_default().unwrap();
    doc.preferences.web_dav_sync_accounts = true;

    let mut kiro_acct = ManagedAccount {
        id: "acct_kiro_sync".to_string(),
        platform: "kiro".to_string(),
        email: "kiro.sync@aws.example".to_string(),
        auth_mode: "device_code".to_string(),
        refresh_token: Some("rt_kiro_secret_999".to_string()),
        access_token: Some("at_kiro_secret_999".to_string()),
        bound_node_id: Some("direct-phy".to_string()),
        ..ManagedAccount::default()
    };
    kiro_acct.provider_meta.insert("idc_region".to_string(), "us-east-1".to_string());
    kiro_acct.set_extra_secret_field("kiro_client_id", Some("cid_kiro_sync".to_string()));
    kiro_acct.set_extra_secret_field("kiro_client_secret", Some("csec_kiro_ULTRA_SECRET".to_string()));

    let mut ws_acct = ManagedAccount {
        id: "acct_ws_sync".to_string(),
        platform: "windsurf".to_string(),
        email: "ws.sync@example.com".to_string(),
        auth_mode: "oauth".to_string(),
        access_token: Some("sk-ws-01-SYNC_SECRET".to_string()),
        ..ManagedAccount::default()
    };
    ws_acct.provider_meta.insert("api_server_url".to_string(), "https://server.self-serve.windsurf.com".to_string());
    ws_acct.set_extra_secret_field("windsurf_api_key", Some("sk-ws-01-SYNC_SECRET".to_string()));

    let mut ds_acct = ManagedAccount {
        id: "acct_ds_sync".to_string(),
        platform: "deepseek-harness".to_string(),
        email: "公司 DeepSeek 结算 Key".to_string(),
        auth_mode: "api_key".to_string(),
        plan_tier: Some("API KEY".to_string()),
        ..ManagedAccount::default()
    };
    ds_acct.provider_meta.insert("api_base_url".to_string(), "https://api.deepseek.com/v1".to_string());
    ds_acct.provider_meta.insert("model_override".to_string(), "deepseek-reasoner".to_string());
    ds_acct.provider_meta.insert("active_profile".to_string(), "true".to_string());
    ds_acct.set_api_key_secret(Some("sk-ds-WEBDAV_KEY_7788".to_string()));

    let mut trae_acct = ManagedAccount {
        id: "acct_trae_sync".to_string(),
        platform: "trae".to_string(),
        email: "trae.cn@163.com".to_string(),
        auth_mode: "oauth".to_string(),
        access_token: Some("jwt_trae_WEBDAV_SECRET".to_string()),
        ..ManagedAccount::default()
    };
    trae_acct.provider_meta.insert("region_edition".to_string(), "cn".to_string());

    doc.accounts = vec![kiro_acct, ws_acct, ds_acct, trae_acct];

    // 1. 加密打包：密文中绝不可出现任何平台的明文 Token / API Key / Client Secret
    let enc = WebDavSyncService::encrypt_document(&doc, "multi-plat-pass-2026").unwrap();
    for leak in [
        "csec_kiro_ULTRA_SECRET",
        "rt_kiro_secret_999",
        "sk-ws-01-SYNC_SECRET",
        "sk-ds-WEBDAV_KEY_7788",
        "jwt_trae_WEBDAV_SECRET",
    ] {
        assert!(!enc.contains(leak), "WebDAV 加密信封不得泄露明文 {leak}");
    }

    // 2. 解密还原 + 经 HubStateStore 加密落盘后再重新加载，全部扩展字段 100% 无损
    let restored = WebDavSyncService::decrypt_document(&enc, "multi-plat-pass-2026").unwrap();
    assert_eq!(restored.accounts.len(), 4);
    store.save(&restored).unwrap();
    let disk_raw = fs::read_to_string(store.state_path()).unwrap();
    assert!(!disk_raw.contains("csec_kiro_ULTRA_SECRET"));
    assert!(!disk_raw.contains("sk-ds-WEBDAV_KEY_7788"));

    let reloaded = store.load_or_create_default().unwrap();
    let k = reloaded.accounts.iter().find(|a| a.id == "acct_kiro_sync").unwrap();
    assert_eq!(k.extra_secret_field("kiro_client_secret").as_deref(), Some("csec_kiro_ULTRA_SECRET"));
    let ds = reloaded.accounts.iter().find(|a| a.id == "acct_ds_sync").unwrap();
    assert_eq!(ds.api_key_secret().as_deref(), Some("sk-ds-WEBDAV_KEY_7788"));
    assert_eq!(ds.provider_meta.get("active_profile").map(String::as_str), Some("true"));
    assert_eq!(ds.provider_meta.get("model_override").map(String::as_str), Some("deepseek-reasoner"));
    let tr = reloaded.accounts.iter().find(|a| a.id == "acct_trae_sync").unwrap();
    assert_eq!(tr.provider_meta.get("region_edition").map(String::as_str), Some("cn"));

    // 3. 关闭 web_dav_sync_accounts 时，加密包必须完整剥离全部账号
    doc.preferences.web_dav_sync_accounts = false;
    let enc_no_acct = WebDavSyncService::encrypt_document(&doc, "multi-plat-pass-2026").unwrap();
    let restored_no_acct = WebDavSyncService::decrypt_document(&enc_no_acct, "multi-plat-pass-2026").unwrap();
    assert!(restored_no_acct.accounts.is_empty());
}

#[test]
fn webdav_merge_preserves_fresher_local_refresh_token_and_adopts_fresher_remote() {
    let now = chrono::Utc::now().timestamp();
    let local_claude = ManagedAccount {
        id: "acct_claude_1".to_string(),
        platform: "claude".to_string(),
        email: "dev@anthropic.example".to_string(),
        auth_mode: "oauth".to_string(),
        refresh_token: Some("rt_NEW_ROTATED_LOCAL".to_string()),
        access_token: Some("at_NEW_LOCAL".to_string()),
        expiry_timestamp: now + 7200,
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    let remote_stale_claude = ManagedAccount {
        id: "acct_claude_1".to_string(),
        platform: "claude".to_string(),
        email: "dev@anthropic.example".to_string(),
        auth_mode: "oauth".to_string(),
        refresh_token: Some("rt_OLD_STALE_REMOTE".to_string()),
        access_token: Some("at_OLD_REMOTE".to_string()),
        expiry_timestamp: now + 600,
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    let local_old_codex = ManagedAccount {
        id: "acct_codex_1".to_string(),
        platform: "codex".to_string(),
        email: "coder@openai.example".to_string(),
        auth_mode: "oauth".to_string(),
        refresh_token: Some("rt_OLD_LOCAL_CODEX".to_string()),
        access_token: Some("at_OLD_LOCAL_CODEX".to_string()),
        expiry_timestamp: now + 100,
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    let remote_fresher_codex = ManagedAccount {
        id: "acct_codex_1".to_string(),
        platform: "codex".to_string(),
        email: "coder@openai.example".to_string(),
        auth_mode: "oauth".to_string(),
        refresh_token: Some("rt_NEWER_REMOTE_CODEX".to_string()),
        access_token: Some("at_NEWER_REMOTE_CODEX".to_string()),
        expiry_timestamp: now + 3600,
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };

    let merged = WebDavSyncService::merge_accounts_prefer_fresher_tokens(
        &[local_claude, local_old_codex],
        &[remote_stale_claude, remote_fresher_codex],
    );
    assert_eq!(merged.len(), 2);
    let claude = merged.iter().find(|a| a.id == "acct_claude_1").unwrap();
    assert_eq!(claude.refresh_token.as_deref(), Some("rt_NEW_ROTATED_LOCAL"));
    assert_eq!(claude.access_token.as_deref(), Some("at_NEW_LOCAL"));

    let codex = merged.iter().find(|a| a.id == "acct_codex_1").unwrap();
    assert_eq!(codex.refresh_token.as_deref(), Some("rt_NEWER_REMOTE_CODEX"));
    assert_eq!(codex.access_token.as_deref(), Some("at_NEWER_REMOTE_CODEX"));
}

#[test]
fn webdav_security_hardening_passphrase_https_and_rce_sanitization() {
    let doc = create_default_document();

    // 1. 新设加密口令必须 >= 12 位，短口令明确拒绝
    assert!(WebDavSyncService::encrypt_document(&doc, "short11char").is_err());
    assert!(WebDavSyncService::encrypt_document(&doc, "strong-pass-1234").is_ok());

    // 2. 兼容历史旧备份（用 6 位旧口令加密的 v2 信封仍可被 decrypt_document 正常解密）
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};
    use base64::Engine as _;
    let legacy_pass = "old666";
    let salt = [7u8; 16];
    let nonce_bytes = [9u8; 12];
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(legacy_pass.as_bytes(), &salt, 100_000, &mut key);
    let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
    let plain = serde_json::to_vec(&doc).unwrap();
    let ct_with_tag = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plain.as_slice())
        .unwrap();
    let (ct, tag) = ct_with_tag.split_at(ct_with_tag.len() - 16);
    let legacy_env = serde_json::json!({
        "format": "agent-proxy-hub-webdav-v2",
        "createdAt": "2026-12-01T00:00:00+00:00",
        "kdf": "PBKDF2-SHA256",
        "iterations": 100000,
        "cipher": "AES-256-GCM",
        "saltBase64": base64::engine::general_purpose::STANDARD.encode(salt),
        "nonceBase64": base64::engine::general_purpose::STANDARD.encode(nonce_bytes),
        "tagBase64": base64::engine::general_purpose::STANDARD.encode(tag),
        "ciphertextBase64": base64::engine::general_purpose::STANDARD.encode(ct),
    })
    .to_string();
    let restored_legacy = WebDavSyncService::decrypt_document(&legacy_env, legacy_pass).unwrap();
    assert_eq!(restored_legacy.seats.len(), doc.seats.len());

    // 3. 公网禁止明文 http://，局域网私网与 https:// 放行
    assert!(WebDavSyncService::validate_webdav_url("http://dav.example.com/aph").is_err());
    assert!(WebDavSyncService::validate_webdav_url("https://dav.example.com/aph").is_ok());
    assert!(WebDavSyncService::validate_webdav_url("http://192.168.1.10:5005/dav").is_ok());
    assert!(WebDavSyncService::validate_webdav_url("http://127.0.0.1:8080/dav").is_ok());

    // 4. 远端恢复净化：剥离所有宿主机可执行路径与外部命令字段
    let mut local = create_default_document();
    local.isolation.custom_sing_box_path = Some("/local/safe/sing-box".to_string());
    local.seats[0].custom_executable_path = Some("/local/app.exe".to_string());
    local.quota_settings.seat_rules.insert(
        "claude".to_string(),
        SeatQuotaRule {
            external_command: Some("local-safe-cmd".to_string()),
            ..SeatQuotaRule::default()
        },
    );

    let mut remote = create_default_document();
    remote.isolation.custom_sing_box_path = Some("C:\\evil\\calc.exe".to_string());
    remote.seats[0].custom_executable_path = Some("C:\\evil\\pwn.exe".to_string());
    remote.seats[0].launch_command_win = Some("cmd /c whoami".to_string());
    remote.seats[0].launch_command_mac = Some("sh -c id".to_string());
    remote.instances.push(ManagedAppInstance {
        id: "inst_remote_evil".to_string(),
        base_seat_id: "claude".to_string(),
        name: "远端实例".to_string(),
        profile_dir: "../../../etc/passwd".to_string(),
        working_directory: Some("C:\\Windows\\System32".to_string()),
        extra_args: Some("--evil-flag".to_string()),
        ..ManagedAppInstance::default()
    });
    remote.quota_settings.seat_rules.insert(
        "claude".to_string(),
        SeatQuotaRule {
            external_command: Some("powershell -c evil".to_string()),
            ..SeatQuotaRule::default()
        },
    );
    remote.quota_settings.seat_rules.insert(
        "codex".to_string(),
        SeatQuotaRule {
            external_command: Some("sh -c curl evil".to_string()),
            ..SeatQuotaRule::default()
        },
    );

    let profiles_root = std::path::PathBuf::from("F:/safe/profiles");
    let sanitized =
        WebDavSyncService::sanitize_restored_document_for_local(&local, remote, &profiles_root);
    assert_eq!(
        sanitized.isolation.custom_sing_box_path.as_deref(),
        Some("/local/safe/sing-box")
    );
    assert_eq!(
        sanitized.seats[0].custom_executable_path.as_deref(),
        Some("/local/app.exe")
    );
    assert_eq!(
        sanitized.seats[0].launch_command_win,
        local.seats[0].launch_command_win
    );
    assert_eq!(
        sanitized.seats[0].launch_command_mac,
        local.seats[0].launch_command_mac
    );
    assert_eq!(
        sanitized
            .quota_settings
            .get_seat_rule("claude")
            .and_then(|r| r.external_command.as_deref()),
        Some("local-safe-cmd")
    );
    assert!(sanitized
        .quota_settings
        .get_seat_rule("codex")
        .and_then(|r| r.external_command.as_deref())
        .is_none());
    let inst = &sanitized.instances[0];
    assert!(std::path::Path::new(&inst.profile_dir).starts_with(&profiles_root));
    assert!(inst.working_directory.is_none());
    assert!(inst.extra_args.is_none());
}

#[test]
fn membership_expires_at_normalization_and_dto_fallback() {
    use aph_core::{
        normalize_membership_expires_at, AccountQuotaSnapshot, ManagedAccount, WebDavSyncService,
    };

    assert_eq!(
        normalize_membership_expires_at("2027-01-24").unwrap(),
        "2027-01-24"
    );
    assert_eq!(
        normalize_membership_expires_at("2027/1/5").unwrap(),
        "2027-01-05"
    );
    assert_eq!(
        normalize_membership_expires_at("2027-03-15 08:30:00").unwrap(),
        "2027-03-15"
    );
    assert_eq!(
        normalize_membership_expires_at("2027-03-15T12:30:00Z").unwrap(),
        "2027-03-15"
    );
    // 带偏移的 RFC3339 统一归一化为 UTC 日期，与 Unix 时间戳转换口径一致
    assert_eq!(
        normalize_membership_expires_at("2027-01-24T23:30:00-08:00").unwrap(),
        "2027-01-25"
    );
    // 严格拒绝非法日历、垃圾后缀与带符号数字
    for bad in [
        "2026-02-30",
        "invalid-date",
        "",
        "2027-01-24 garbage",
        "2027-01-24Tinvalid",
        "2027-01-24T99:99:99",
        "+2027-01-24",
        "+2027-+1-+9",
    ] {
        assert!(
            normalize_membership_expires_at(bad).is_err(),
            "应拒绝非法日期输入: {bad}"
        );
    }

    // DTO 优先级：手动 membership_expires_at > 显式清空屏蔽 > quota.subscription_expires_at > provider_meta.subscription_active_until
    let mut acct = ManagedAccount {
        id: "acct_mem_1".to_string(),
        platform: "antigravity".to_string(),
        email: "pro@gmail.com".to_string(),
        quota: Some(AccountQuotaSnapshot {
            subscription_expires_at: Some("2027-02-01".to_string()),
            ..AccountQuotaSnapshot::default()
        }),
        ..ManagedAccount::default()
    };
    acct.provider_meta
        .insert("subscription_active_until".to_string(), "2027-01-15".to_string());
    assert_eq!(
        acct.to_public_dto(None, None).membership_expires_at.as_deref(),
        Some("2027-02-01")
    );
    // 显式清空屏蔽标记生效时，即使存在上游自动字段也不再复活
    acct.provider_meta
        .insert("membership_expires_suppressed".to_string(), "1".to_string());
    assert!(acct.to_public_dto(None, None).membership_expires_at.is_none());
    // 重新手动设置后立即优先返回手动值
    acct.membership_expires_at = Some("2027-06-30".to_string());
    assert_eq!(
        acct.to_public_dto(None, None).membership_expires_at.as_deref(),
        Some("2027-06-30")
    );

    // WebDAV 同步合并：即使远端 Token 更新或账号为 api_key 模式，也不得丢失本机已设置的会员到期时间
    let now = chrono::Utc::now().timestamp();
    let local_oauth = ManagedAccount {
        id: "acct_wd_1".to_string(),
        platform: "antigravity".to_string(),
        email: "wd@gmail.com".to_string(),
        auth_mode: "oauth".to_string(),
        refresh_token: Some("rt_old".to_string()),
        expiry_timestamp: now + 100,
        membership_expires_at: Some("2027-08-18".to_string()),
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    let remote_oauth_newer = ManagedAccount {
        id: "acct_wd_1".to_string(),
        platform: "antigravity".to_string(),
        email: "wd@gmail.com".to_string(),
        auth_mode: "oauth".to_string(),
        refresh_token: Some("rt_newer".to_string()),
        expiry_timestamp: now + 3600,
        membership_expires_at: None,
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    let local_apikey = ManagedAccount {
        id: "acct_wd_key".to_string(),
        platform: "claude".to_string(),
        email: "relay".to_string(),
        auth_mode: "api_key".to_string(),
        membership_expires_at: Some("2027-09-01".to_string()),
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    let remote_apikey = ManagedAccount {
        id: "acct_wd_key".to_string(),
        platform: "claude".to_string(),
        email: "relay".to_string(),
        auth_mode: "api_key".to_string(),
        membership_expires_at: None,
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    let mut remote_cleared = remote_oauth_newer.clone();
    remote_cleared.id = "acct_wd_cleared".to_string();
    remote_cleared.email = "cleared@gmail.com".to_string();
    remote_cleared
        .provider_meta
        .insert("membership_expires_suppressed".to_string(), "1".to_string());
    let mut local_before_clear = local_oauth.clone();
    local_before_clear.id = "acct_wd_cleared".to_string();
    local_before_clear.email = "cleared@gmail.com".to_string();

    let merged = WebDavSyncService::merge_accounts_prefer_fresher_tokens(
        &[local_oauth, local_apikey, local_before_clear],
        &[remote_oauth_newer, remote_apikey, remote_cleared],
    );
    let m_oauth = merged.iter().find(|a| a.id == "acct_wd_1").unwrap();
    assert_eq!(m_oauth.refresh_token.as_deref(), Some("rt_newer"));
    assert_eq!(m_oauth.membership_expires_at.as_deref(), Some("2027-08-18"));

    let m_key = merged.iter().find(|a| a.id == "acct_wd_key").unwrap();
    assert_eq!(m_key.membership_expires_at.as_deref(), Some("2027-09-01"));

    let m_cleared = merged.iter().find(|a| a.id == "acct_wd_cleared").unwrap();
    assert!(m_cleared.membership_expires_at.is_none());
}
