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

    // 1. 首次创建应包含全部 22 个席位与直出节点
    let initial = store.load_or_create_default().unwrap();
    assert_eq!(initial.seats.len(), 22);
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
    assert_eq!(recovered.seats.len(), 22);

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
