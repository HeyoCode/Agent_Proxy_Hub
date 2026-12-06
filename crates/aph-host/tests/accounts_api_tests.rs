use aph_host::{start_hub_server, HubHostOptions};
use axum::routing::{get, post};
use axum::{Json, Router};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::net::TcpListener;

async fn spawn_mock_google_oauth_server() -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route(
            "/token",
            post(|| async {
                Json(json!({
                    "access_token": "ya29.mock-fresh-access-token",
                    "token_type": "Bearer",
                    "expires_in": 3600,
                    "refresh_token": "1//0gMockOAuthRefreshToken1234567890"
                }))
            }),
        )
        .route(
            "/userinfo",
            get(|| async {
                Json(json!({
                    "email": "mock.user@gmail.com",
                    "name": "Mock Developer"
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock oauth");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{}", addr.port()), handle)
}

#[tokio::test]
async fn antigravity_accounts_full_lifecycle_secrets_no_store_and_switch() {
    let tmp_hub = tempfile::tempdir().expect("tmp hub");
    let tmp_home = tempfile::tempdir().expect("tmp home");
    let (mock_base, mock_handle) = spawn_mock_google_oauth_server().await;

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
    })
    .await
    .expect("start hub server");

    {
        let mut ep = srv.coordinator.oauth_endpoint_override.lock().unwrap();
        *ep = Some((format!("{mock_base}/token"), format!("{mock_base}/userinfo")));
    }

    let base = srv.base_url();
    let client = Client::new();

    // 1. 预览多字段解析（不吐明文密码）
    let raw_line = "team.jp@gmail.com----JpPass#2026----rec.jp@outlook.com----JBSWY3DPEHPK3PXP----1//0gRealRefreshTokenTest1234567890";
    let prev: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-preview"))
        .json(&json!({ "rawText": raw_line }))
        .send()
        .await
        .expect("preview")
        .json()
        .await
        .expect("preview json");
    assert_eq!(prev["validCount"], 1);
    assert_eq!(prev["credentialCount"], 1);
    assert!(!prev.to_string().contains("JpPass#2026"));
    assert!(!prev.to_string().contains("JBSWY3DPEHPK3PXP"));

    // 2. 导入 RT + 密码 + 辅邮 + 2FA
    let imp: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-rt"))
        .json(&json!({ "rawText": raw_line, "labelPrefix": "测试日区" }))
        .send()
        .await
        .expect("import")
        .json()
        .await
        .expect("import json");
    assert_eq!(imp["importedCount"], 1);
    assert_eq!(imp["failedCount"], 0);

    // 3. 列表接口严格脱敏（仅布尔标记）
    let list_res: Value = client
        .get(format!("{base}/api/accounts/antigravity"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("list json");
    let accounts = list_res["accounts"].as_array().expect("accounts array");
    assert_eq!(accounts.len(), 1);
    let acct_id = accounts[0]["id"].as_str().expect("id").to_string();
    assert_eq!(accounts[0]["email"], "mock.user@gmail.com");
    assert_eq!(accounts[0]["hasPassword"], true);
    assert_eq!(accounts[0]["hasRecoveryEmail"], true);
    assert_eq!(accounts[0]["hasTotp"], true);
    assert!(!list_res.to_string().contains("JpPass#2026"));
    assert!(!list_res.to_string().contains("JBSWY3DPEHPK3PXP"));

    // 4. POST /secrets：拒绝 cross-site；正常请求返回 no-store + 密码 + 实时 6 位 2FA
    let blocked = client
        .post(format!("{base}/api/accounts/antigravity/{acct_id}/secrets"))
        .header("Sec-Fetch-Site", "cross-site")
        .send()
        .await
        .expect("blocked secrets");
    assert_eq!(blocked.status().as_u16(), 403);

    let sec_resp = client
        .post(format!("{base}/api/accounts/antigravity/{acct_id}/secrets"))
        .send()
        .await
        .expect("secrets");
    assert_eq!(sec_resp.status().as_u16(), 200);
    let cc = sec_resp
        .headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(cc.contains("no-store"));
    let sec_json: Value = sec_resp.json().await.expect("secrets json");
    assert_eq!(sec_json["password"], "JpPass#2026");
    assert_eq!(sec_json["recoveryEmail"], "rec.jp@outlook.com");
    assert_eq!(sec_json["totpSecret"], "JBSWY3DPEHPK3PXP");
    let code = sec_json["totpCode"].as_str().expect("totpCode");
    assert_eq!(code.len(), 6);
    assert!(code.chars().all(|c| c.is_ascii_digit()));

    // 5. PATCH 修改备注绝不误清密码与 2FA
    let patched: Value = client
        .patch(format!("{base}/api/accounts/antigravity/{acct_id}"))
        .json(&json!({ "label": "主力 Pro 号" }))
        .send()
        .await
        .expect("patch")
        .json()
        .await
        .expect("patch json");
    assert_eq!(patched["label"], "主力 Pro 号");
    assert_eq!(patched["hasPassword"], true);
    assert_eq!(patched["hasTotp"], true);

    // 6. 切号前模拟本机已存在同邮箱但不同 RT 的本地登录会话，切号绝对不能分裂出「切号前自动备份原号」副本
    let token_file = tmp_home
        .path()
        .join(".gemini")
        .join("jetski-standalone-oauth-token");
    std::fs::create_dir_all(token_file.parent().unwrap()).expect("create .gemini dir");
    std::fs::write(
        &token_file,
        r#"{"token":{"access_token":"ya29.older-local-token","token_type":"Bearer","refresh_token":"1//0gDifferentLocalSessionRT999999","expiry":"2099-01-01T00:00:00Z"},"auth_method":"consumer","id_token_email":"mock.user@gmail.com"}"#,
    )
    .expect("seed same-email different-rt local cred");

    // 切号（autoRestart=false）写入隔离临时主目录的 jetski-standalone-oauth-token（必须保留 id_token_email）
    let sw: Value = client
        .post(format!("{base}/api/accounts/antigravity/{acct_id}/switch"))
        .json(&json!({ "autoRestart": false, "syncSeatNode": true }))
        .send()
        .await
        .expect("switch")
        .json()
        .await
        .expect("switch json");
    assert_eq!(sw["ok"], true);
    assert!(token_file.is_file());
    let file_raw = std::fs::read_to_string(&token_file).expect("read written token file");
    assert!(file_raw.contains("ya29.mock-fresh-access-token"));
    assert!(file_raw.contains("1//0gRealRefreshTokenTest1234567890"));
    assert!(file_raw.contains("\"id_token_email\":\"mock.user@gmail.com\""));

    // 确认未分裂出第二个 mock.user@gmail.com 账号，且激活账号严格唯一
    let after_switch_list: Value = client
        .get(format!("{base}/api/accounts/antigravity"))
        .send()
        .await
        .expect("list after switch")
        .json()
        .await
        .expect("list json");
    assert_eq!(after_switch_list["totalCount"], 1);
    let accts_after = after_switch_list["accounts"].as_array().expect("accounts array");
    assert_eq!(accts_after.len(), 1);
    assert_eq!(accts_after.iter().filter(|a| a["isActive"] == true).count(), 1);

    // 7. 删除账号后，模拟本机仅有 id_token_email（无 id_token 且 access_token 已过期）一键捕获，必须识别真实邮箱与昵称
    let del: Value = client
        .delete(format!("{base}/api/accounts/antigravity/{acct_id}"))
        .send()
        .await
        .expect("delete")
        .json()
        .await
        .expect("delete json");
    assert_eq!(del["removed"], 1);

    std::fs::write(
        &token_file,
        r#"{"token":{"access_token":"ya29.expired-token","token_type":"Bearer","refresh_token":"1//0gLocalCapturedRT1234567890","expiry":"2020-01-01T00:00:00Z"},"auth_method":"consumer","id_token_email":"native.captured@gmail.com"}"#,
    )
    .expect("write native-like local cred");
    let cap: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-local"))
        .send()
        .await
        .expect("capture local agy")
        .json()
        .await
        .expect("capture local agy json");
    assert_eq!(cap["ok"], true);
    assert_eq!(cap["account"]["email"], "mock.user@gmail.com");
    assert_eq!(cap["account"]["displayName"], "Mock Developer");
    assert!(!cap["account"]["email"].as_str().unwrap_or("").ends_with("@antigravity.local"));

    srv.shutdown();
    mock_handle.abort();
}

#[tokio::test]
async fn multi_platform_codex_claude_gemini_accounts_end_to_end() {
    let tmp_hub = tempfile::tempdir().expect("hub dir");
    let tmp_home = tempfile::tempdir().expect("home dir");

    // 预置隔离临时目录中的本机 Codex & Gemini CLI 凭据与 Claude 代理接管配置
    std::fs::create_dir_all(tmp_home.path().join(".codex")).expect("codex dir");
    std::fs::write(
        tmp_home.path().join(".codex").join("auth.json"),
        r#"{"tokens":{"access_token":"at_codex_local","refresh_token":"rt_codex_local","account_id":"acct_ws_01"}}"#,
    )
    .expect("seed codex");

    std::fs::create_dir_all(tmp_home.path().join(".claude")).expect("claude dir");
    std::fs::write(
        tmp_home.path().join(".claude").join("settings.json"),
        r#"{"env":{"HTTP_PROXY":"http://127.0.0.1:17891","HTTPS_PROXY":"http://127.0.0.1:17891"}}"#,
    )
    .expect("seed claude settings");

    std::fs::create_dir_all(tmp_home.path().join(".gemini")).expect("gemini dir");
    std::fs::write(
        tmp_home.path().join(".gemini").join("oauth_creds.json"),
        r#"{"access_token":"ya29.gm_local","refresh_token":"1//0g_gm_local","token_type":"Bearer"}"#,
    )
    .expect("seed gemini");
    std::fs::write(
        tmp_home.path().join(".gemini").join("google_accounts.json"),
        r#"{"active":"gm.user@gmail.com","old":[]}"#,
    )
    .expect("seed gemini accounts");

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = reqwest::Client::builder().no_proxy().build().expect("http");

    // 1. 列出全部 20 个平台能力（Phase 1-3 11 平台 + Phase 4 9 款通用 CLI，覆盖全部 22 款席位）
    let plats: Value = client
        .get(format!("{base}/api/accounts/platforms"))
        .send()
        .await
        .expect("platforms")
        .json()
        .await
        .expect("platforms json");
    assert_eq!(plats["platforms"].as_array().map(Vec::len), Some(20));

    // 2. 捕获本机 Codex 账号
    let cap_codex: Value = client
        .post(format!("{base}/api/accounts/codex/capture-local"))
        .send()
        .await
        .expect("capture codex")
        .json()
        .await
        .expect("capture codex json");
    assert_eq!(cap_codex["ok"], true);
    assert_eq!(cap_codex["account"]["platform"], "codex");
    assert_eq!(cap_codex["account"]["isActive"], true);

    // 3. 添加 Claude API Key 档案 + 脱敏校验 + 按需查密 + 切号不破坏代理配置
    let add_claude: Value = client
        .post(format!("{base}/api/accounts/claude/add-api-key"))
        .json(&json!({
            "name": "公司结算 Key",
            "apiKey": "sk-ant-api03-TEST_SECRET_8899",
            "apiBaseUrl": "https://relay.example.com"
        }))
        .send()
        .await
        .expect("add claude api key")
        .json()
        .await
        .expect("add claude json");
    assert_eq!(add_claude["ok"], true);
    let claude_id = add_claude["account"]["id"].as_str().expect("claude id").to_string();
    assert_eq!(add_claude["account"]["hasApiKey"], true);
    assert!(!serde_json::to_string(&add_claude).unwrap().contains("TEST_SECRET_8899"));

    let sec_resp = client
        .post(format!("{base}/api/accounts/claude/{claude_id}/secrets"))
        .send()
        .await
        .expect("claude secrets");
    assert!(sec_resp
        .headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("no-store"));
    let sec_json: Value = sec_resp.json().await.expect("sec json");
    assert_eq!(sec_json["apiKey"], "sk-ant-api03-TEST_SECRET_8899");

    let sw_claude: Value = client
        .post(format!("{base}/api/accounts/claude/{claude_id}/switch"))
        .json(&json!({ "launchTerminal": false, "syncSeatNode": true }))
        .send()
        .await
        .expect("switch claude")
        .json()
        .await
        .expect("switch claude json");
    assert_eq!(sw_claude["ok"], true);
    let claude_settings = std::fs::read_to_string(tmp_home.path().join(".claude").join("settings.json"))
        .expect("read settings");
    assert!(claude_settings.contains("127.0.0.1:17891"));
    assert!(claude_settings.contains("sk-ant-api03-TEST_SECRET_8899"));
    assert!(claude_settings.contains("https://relay.example.com"));

    // 4. 捕获本机 Gemini CLI 账号 + 验证 /api/overview 下发 platformPools
    let cap_gm: Value = client
        .post(format!("{base}/api/accounts/gemini-cli/capture-local"))
        .send()
        .await
        .expect("capture gemini")
        .json()
        .await
        .expect("capture gemini json");
    assert_eq!(cap_gm["ok"], true);
    assert_eq!(cap_gm["account"]["email"], "gm.user@gmail.com");

    let overview: Value = client
        .get(format!("{base}/api/overview"))
        .send()
        .await
        .expect("overview")
        .json()
        .await
        .expect("overview json");
    let pools = overview["platformPools"].as_array().expect("platformPools");
    assert_eq!(pools.len(), 20);

    srv.shutdown();
}

#[tokio::test]
async fn phase2_cursor_copilot_kiro_and_claude_anti_overwrite_end_to_end() {
    use aph_apps::{
        read_local_copilot_credential, read_local_cursor_credential, read_local_kiro_credential,
        resolve_cursor_vscdb_path, sha1_hex_lower, write_local_copilot_credential,
        write_local_cursor_credential, write_local_kiro_credential, KIRO_BUILDER_ID_START_URL,
    };
    use aph_host::multi_accounts_api::{
        clear_platform_rate_limit, platform_rate_limit_cooldown_secs,
        record_platform_rate_limit_429,
    };
    use std::collections::BTreeMap;

    let tmp_hub = tempfile::tempdir().expect("hub dir");
    let tmp_home = tempfile::tempdir().expect("home dir");
    let home = tmp_home.path();

    // 1. 预置隔离临时主目录中的 Cursor state.vscdb（含旧缓存键）、Copilot hosts.json、Kiro SSO cache 与 Claude .credentials.json
    let cursor_db = resolve_cursor_vscdb_path(Some(home)).expect("cursor db path");
    std::fs::create_dir_all(cursor_db.parent().unwrap()).expect("cursor db dir");
    {
        let conn = rusqlite::Connection::open(&cursor_db).expect("create cursor db");
        conn.execute(
            "CREATE TABLE IF NOT EXISTS ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)",
            [],
        )
        .expect("create ItemTable");
        conn.execute(
            "INSERT INTO ItemTable (key, value) VALUES ('cursorAuth/stripeSubscriptionStatus', 'trialing')",
            [],
        )
        .expect("seed stale key");
    }
    write_local_cursor_credential(
        "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJhdXRoMHx1c2VyXzAxIn0.sig",
        Some("rt_cursor_local_01"),
        "cursor.local@example.com",
        Some("auth0|user_01"),
        Some("pro"),
        Some(home),
    )
    .expect("seed cursor vscdb");

    write_local_copilot_credential("octocat-local", "gho_local_copilot_token_01", Some(home))
        .expect("seed copilot hosts");

    let mut kiro_meta = BTreeMap::new();
    kiro_meta.insert("auth_method".to_string(), "IdC".to_string());
    kiro_meta.insert("idc_region".to_string(), "us-east-1".to_string());
    kiro_meta.insert("start_url".to_string(), KIRO_BUILDER_ID_START_URL.to_string());
    kiro_meta.insert(
        "profile_arn".to_string(),
        "arn:aws:codewhisperer:us-east-1:123456789012:profile/demo".to_string(),
    );
    write_local_kiro_credential(
        "at_kiro_local_01",
        Some("rt_kiro_local_01"),
        1_893_456_000,
        &kiro_meta,
        Some("oidc_client_id_01"),
        Some("oidc_client_secret_super_secret"),
        Some(home),
    )
    .expect("seed kiro sso cache");

    // 预置一个较新的 Claude 本地凭据（expiresAt = 2035 年）与 ~/.claude.json 邮箱信息
    std::fs::create_dir_all(home.join(".claude")).expect("claude dir");
    std::fs::write(
        home.join(".claude.json"),
        r#"{"oauthAccount":{"emailAddress":"claude.guard@example.com"}}"#,
    )
    .expect("seed claude.json");
    std::fs::write(
        home.join(".claude").join(".credentials.json"),
        serde_json::to_string(&json!({
            "claudeAiOauth": {
                "accessToken": "sk-ant-oat01-FRESH_VAULT_TOKEN",
                "refreshToken": "sk-ant-ort01-FRESH_VAULT_RT",
                "expiresAt": 2_051_222_400_000i64,
                "emailAddress": "claude.guard@example.com"
            }
        }))
        .unwrap(),
    )
    .expect("seed fresh claude cred");

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(home.to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = reqwest::Client::builder().no_proxy().build().expect("http");

    // 2. Cursor：本机 state.vscdb 捕获 + 导入第 2 个账号 + 切换（验证 state.vscdb 单事务清理旧键并原子替换）
    let cap_cursor: Value = client
        .post(format!("{base}/api/accounts/cursor/capture-local"))
        .send()
        .await
        .expect("capture cursor")
        .json()
        .await
        .expect("capture cursor json");
    assert_eq!(cap_cursor["ok"], true);
    assert_eq!(cap_cursor["account"]["platform"], "cursor");
    assert_eq!(cap_cursor["account"]["email"], "cursor.local@example.com");

    let imp_cursor: Value = client
        .post(format!("{base}/api/accounts/cursor/import"))
        .json(&json!({
            "rawText": serde_json::to_string(&json!({
                "email": "cursor.second@example.com",
                "access_token": "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJhdXRoMHx1c2VyXzAyIn0.sig2",
                "refresh_token": "rt_cursor_second_02",
                "membership_type": "ultra"
            })).unwrap()
        }))
        .send()
        .await
        .expect("import cursor")
        .json()
        .await
        .expect("import cursor json");
    assert_eq!(imp_cursor["importedCount"], 1);
    let cursor_list: Value = client
        .get(format!("{base}/api/accounts/cursor"))
        .send()
        .await
        .expect("list cursor")
        .json()
        .await
        .expect("list cursor json");
    let cursor_second_id = cursor_list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["email"] == "cursor.second@example.com")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let sw_cursor: Value = client
        .post(format!("{base}/api/accounts/cursor/{cursor_second_id}/switch"))
        .json(&json!({ "closeRunningApp": false, "syncSeatNode": true }))
        .send()
        .await
        .expect("switch cursor")
        .json()
        .await
        .expect("switch cursor json");
    assert_eq!(sw_cursor["ok"], true);
    let cur_after = read_local_cursor_credential(Some(home))
        .expect("cursor after switch")
        .expect("cursor cred present");
    assert_eq!(cur_after.email, "cursor.second@example.com");
    assert_eq!(cur_after.refresh_token.as_deref(), Some("rt_cursor_second_02"));
    {
        let conn = rusqlite::Connection::open(&cursor_db).expect("open cursor db");
        let stale_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM ItemTable WHERE key = 'cursorAuth/stripeSubscriptionStatus'",
                [],
                |r| r.get(0),
            )
            .expect("query stale key");
        assert_eq!(stale_cnt, 0, "切号单事务必须清除旧 stripeSubscriptionStatus 缓存键");
    }

    // 3. GitHub Copilot：本机 hosts.json 捕获 + 导入第 2 个账号 + 切换写入 hosts.json & apps.json
    let cap_cp: Value = client
        .post(format!("{base}/api/accounts/copilot/capture-local"))
        .send()
        .await
        .expect("capture copilot")
        .json()
        .await
        .expect("capture copilot json");
    assert_eq!(cap_cp["ok"], true);
    assert_eq!(cap_cp["account"]["platform"], "copilot");

    let imp_cp: Value = client
        .post(format!("{base}/api/accounts/copilot/import"))
        .json(&json!({
            "rawText": serde_json::to_string(&json!({
                "login": "octocat-work",
                "oauth_token": "gho_work_copilot_token_02"
            })).unwrap()
        }))
        .send()
        .await
        .expect("import copilot")
        .json()
        .await
        .expect("import copilot json");
    assert_eq!(imp_cp["importedCount"], 1);
    let cp_list: Value = client
        .get(format!("{base}/api/accounts/copilot"))
        .send()
        .await
        .expect("list copilot")
        .json()
        .await
        .expect("list copilot json");
    let cp_work_id = cp_list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["email"] == "octocat-work")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let sw_cp: Value = client
        .post(format!("{base}/api/accounts/copilot/{cp_work_id}/switch"))
        .json(&json!({ "launchTerminal": false, "syncSeatNode": true }))
        .send()
        .await
        .expect("switch copilot")
        .json()
        .await
        .expect("switch copilot json");
    assert_eq!(sw_cp["ok"], true);
    let cp_after = read_local_copilot_credential(Some(home))
        .expect("copilot after switch")
        .expect("copilot cred present");
    assert_eq!(cp_after.access_token.as_deref(), Some("gho_work_copilot_token_02"));

    // 4. Kiro：本机 SSO cache 捕获（严格脱敏校验 extra_secrets 不泄露）+ 成套切换 + 封禁态 HTTP 403 拒绝切换
    let cap_kiro: Value = client
        .post(format!("{base}/api/accounts/kiro/capture-local"))
        .send()
        .await
        .expect("capture kiro")
        .json()
        .await
        .expect("capture kiro json");
    assert_eq!(cap_kiro["ok"], true);
    assert_eq!(cap_kiro["account"]["platform"], "kiro");
    assert!(!serde_json::to_string(&cap_kiro).unwrap().contains("oidc_client_secret_super_secret"));
    let kiro_id = cap_kiro["account"]["id"].as_str().unwrap().to_string();

    let sw_kiro: Value = client
        .post(format!("{base}/api/accounts/kiro/{kiro_id}/switch"))
        .json(&json!({ "syncSeatNode": true }))
        .send()
        .await
        .expect("switch kiro")
        .json()
        .await
        .expect("switch kiro json");
    assert_eq!(sw_kiro["ok"], true);
    let kiro_after = read_local_kiro_credential(Some(home))
        .expect("kiro after switch")
        .expect("kiro cred present");
    assert_eq!(kiro_after.access_token.as_deref(), Some("at_kiro_local_01"));
    assert_eq!(
        kiro_after.extra_secrets.get("kiro_client_secret").map(String::as_str),
        Some("oidc_client_secret_super_secret")
    );
    let hash_file = home
        .join(".aws")
        .join("sso")
        .join("cache")
        .join(format!("{}.json", sha1_hex_lower(KIRO_BUILDER_ID_START_URL)));
    assert!(hash_file.is_file());

    // 标记 Kiro 账号为 banned 后，切号必须返回 403 Forbidden
    {
        let mut doc = srv.coordinator.doc.lock().unwrap();
        let acc = doc.accounts.iter_mut().find(|a| a.id == kiro_id).unwrap();
        acc.status = "banned".to_string();
    }
    let banned_resp = client
        .post(format!("{base}/api/accounts/kiro/{kiro_id}/switch"))
        .json(&json!({ "syncSeatNode": true }))
        .send()
        .await
        .expect("switch banned kiro");
    assert_eq!(banned_resp.status().as_u16(), 403);

    // 5. Phase 1 细化 #1：Claude Code expiresAt 防覆盖保护
    // 先捕获较新（2035 年过期）的本地 .credentials.json 入库
    let cap_claude_fresh: Value = client
        .post(format!("{base}/api/accounts/claude/capture-local"))
        .send()
        .await
        .expect("capture fresh claude")
        .json()
        .await
        .expect("capture fresh claude json");
    assert_eq!(cap_claude_fresh["ok"], true);
    {
        let doc = srv.coordinator.doc.lock().unwrap();
        let acc = doc
            .accounts
            .iter()
            .find(|a| a.platform == "claude" && a.email == "claude.guard@example.com")
            .expect("claude guard account after fresh capture");
        assert_eq!(acc.access_token.as_deref(), Some("sk-ant-oat01-FRESH_VAULT_TOKEN"));
        assert!(acc.expiry_timestamp >= 2_051_222_400);
    }

    // 再把磁盘 .credentials.json 降级为旧版（2023 年过期）并再次捕获，绝不可覆盖金库里 2035 年的新 Token
    std::fs::write(
        home.join(".claude").join(".credentials.json"),
        serde_json::to_string(&json!({
            "claudeAiOauth": {
                "accessToken": "sk-ant-oat01-STALE_LOCAL_TOKEN",
                "refreshToken": "sk-ant-ort01-STALE_LOCAL_RT",
                "expiresAt": 1_700_000_000_000i64,
                "emailAddress": "claude.guard@example.com"
            }
        }))
        .unwrap(),
    )
    .expect("overwrite stale claude cred");

    let cap_claude_stale: Value = client
        .post(format!("{base}/api/accounts/claude/capture-local"))
        .send()
        .await
        .expect("capture stale claude")
        .json()
        .await
        .expect("capture stale claude json");
    assert_eq!(cap_claude_stale["ok"], true);
    {
        let doc = srv.coordinator.doc.lock().unwrap();
        let acc = doc
            .accounts
            .iter()
            .find(|a| a.platform == "claude" && a.email == "claude.guard@example.com")
            .expect("claude guard account");
        let fresh_at = acc.access_token.as_deref().unwrap_or_default();
        assert_eq!(fresh_at, "sk-ant-oat01-FRESH_VAULT_TOKEN");
    }

    // 6. Phase 1 细化 #2：分平台 429 指数退避（10m -> 20m -> 40m -> 60m 且仅隔离单平台）
    clear_platform_rate_limit("claude");
    clear_platform_rate_limit("codex");
    assert_eq!(platform_rate_limit_cooldown_secs("claude"), 0);
    assert_eq!(record_platform_rate_limit_429("claude"), 10);
    assert_eq!(record_platform_rate_limit_429("claude"), 20);
    assert_eq!(record_platform_rate_limit_429("claude"), 40);
    assert_eq!(record_platform_rate_limit_429("claude"), 60);
    assert_eq!(record_platform_rate_limit_429("claude"), 60);
    assert!(platform_rate_limit_cooldown_secs("claude") > 3500);
    assert_eq!(platform_rate_limit_cooldown_secs("codex"), 0);
    clear_platform_rate_limit("claude");
    assert_eq!(platform_rate_limit_cooldown_secs("claude"), 0);

    srv.shutdown();
}

#[tokio::test]
async fn phase3_windsurf_zed_trae_codebuddy_end_to_end() {
    use aph_apps::{
        read_local_codebuddy_credential, read_local_trae_credential,
        read_local_windsurf_credential, read_local_zed_credential, resolve_codebuddy_vscdb_path,
        resolve_trae_storage_path, resolve_windsurf_vscdb_path, write_local_codebuddy_credential,
        write_local_trae_credential, write_local_windsurf_credential, write_local_zed_credential,
    };
    use std::collections::BTreeMap;

    let tmp_hub = tempfile::tempdir().expect("hub dir");
    let tmp_home = tempfile::tempdir().expect("home dir");
    let home = tmp_home.path();

    // 1. 预置隔离临时主目录中的 Windsurf state.vscdb、Zed credentials、Trae storage.json、CodeBuddy CLI+vscdb
    let ws_db = resolve_windsurf_vscdb_path(Some(home)).expect("ws db path");
    std::fs::create_dir_all(ws_db.parent().unwrap()).expect("ws dir");
    {
        let conn = rusqlite::Connection::open(&ws_db).expect("open ws db");
        conn.execute(
            "CREATE TABLE IF NOT EXISTS ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)",
            [],
        )
        .expect("create ws table");
    }
    write_local_windsurf_credential(
        "sk-ws-01-LOCAL_SECRET_KEY",
        "ws.local@example.com",
        Some("WS Local"),
        Some("https://server.self-serve.windsurf.com"),
        Some(home),
    )
    .expect("seed windsurf");

    write_local_zed_credential("88421", "zed_local_tok_01", Some(home)).expect("seed zed");

    let trae_storage = resolve_trae_storage_path("intl", Some(home)).expect("trae path");
    std::fs::create_dir_all(trae_storage.parent().unwrap()).expect("trae dir");
    std::fs::write(&trae_storage, r#"{"telemetry.machineId":"preserve-ide-id"}"#)
        .expect("seed trae base");
    let mut trae_meta = BTreeMap::new();
    trae_meta.insert("trae_user_id".to_string(), "uid_trae_local".to_string());
    write_local_trae_credential(
        "jwt_trae_local_01",
        Some("rt_trae_local_01"),
        "trae.sg@example.com",
        "intl",
        &trae_meta,
        Some(home),
    )
    .expect("seed trae");

    let cb_db = resolve_codebuddy_vscdb_path("cn", Some(home)).expect("cb db path");
    std::fs::create_dir_all(cb_db.parent().unwrap()).expect("cb dir");
    {
        let conn = rusqlite::Connection::open(&cb_db).expect("open cb db");
        conn.execute(
            "CREATE TABLE IF NOT EXISTS ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)",
            [],
        )
        .expect("create cb table");
    }
    write_local_codebuddy_credential(
        "cb_at_local_01",
        Some("cb_rt_local_01"),
        "cb.cn@qq.com",
        "cn",
        1_893_456_000,
        &BTreeMap::new(),
        Some(home),
    )
    .expect("seed codebuddy");

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(home.to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = reqwest::Client::builder().no_proxy().build().expect("http");

    // 2. Windsurf：捕获本机 + 导入第 2 个号 + 单事务切号 + 脱敏校验
    let cap_ws: Value = client
        .post(format!("{base}/api/accounts/windsurf/capture-local"))
        .send()
        .await
        .expect("capture ws")
        .json()
        .await
        .expect("capture ws json");
    assert_eq!(cap_ws["ok"], true);
    assert_eq!(cap_ws["account"]["email"], "ws.local@example.com");
    assert!(!serde_json::to_string(&cap_ws).unwrap().contains("sk-ws-01-LOCAL_SECRET_KEY"));

    let imp_ws: Value = client
        .post(format!("{base}/api/accounts/windsurf/import"))
        .json(&json!({
            "skipVerify": true,
            "rawText": serde_json::to_string(&json!({
                "email": "ws.second@example.com",
                "apiKey": "sk-ws-01-SECOND_KEY",
                "apiServerUrl": "https://server.self-serve.windsurf.com"
            })).unwrap()
        }))
        .send()
        .await
        .expect("import ws")
        .json()
        .await
        .expect("import ws json");
    assert_eq!(imp_ws["importedCount"], 1);
    let ws_list: Value = client
        .get(format!("{base}/api/accounts/windsurf"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ws2_id = ws_list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["email"] == "ws.second@example.com")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let sw_ws: Value = client
        .post(format!("{base}/api/accounts/windsurf/{ws2_id}/switch"))
        .json(&json!({ "closeRunningApp": false, "syncSeatNode": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sw_ws["ok"], true);
    let ws_after = read_local_windsurf_credential(Some(home)).unwrap().unwrap();
    assert_eq!(ws_after.email, "ws.second@example.com");
    assert_eq!(ws_after.access_token.as_deref(), Some("sk-ws-01-SECOND_KEY"));

    // 3. Zed：捕获本机 + 导入 + 原子切换 + RSA-OAEP 登录会话创建
    let cap_zed: Value = client
        .post(format!("{base}/api/accounts/zed/capture-local"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cap_zed["ok"], true);

    let imp_zed: Value = client
        .post(format!("{base}/api/accounts/zed/import"))
        .json(&json!({
            "skipVerify": true,
            "rawText": serde_json::to_string(&json!({
                "user_id": "99512",
                "login": "zed-work",
                "access_token": "zed_work_tok_02"
            })).unwrap()
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imp_zed["importedCount"], 1);
    let zed_list: Value = client
        .get(format!("{base}/api/accounts/zed"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let zed2_id = zed_list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["email"] == "zed-work")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let sw_zed: Value = client
        .post(format!("{base}/api/accounts/zed/{zed2_id}/switch"))
        .json(&json!({ "syncSeatNode": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sw_zed["ok"], true);
    let zed_after = read_local_zed_credential(Some(home)).unwrap().unwrap();
    assert_eq!(zed_after.provider_meta.get("zed_user_id").map(String::as_str), Some("99512"));
    assert_eq!(zed_after.access_token.as_deref(), Some("zed_work_tok_02"));

    let zed_oauth: Value = client
        .post(format!("{base}/api/accounts/zed/oauth/start"))
        .json(&json!({ "openBrowser": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(zed_oauth["authUrl"].as_str().unwrap_or("").starts_with("https://zed.dev/native_app_signin?native_app_port="));
    assert!(zed_oauth["userCode"].as_str().unwrap_or("").starts_with("sha256:"));
    let _ = client
        .post(format!("{base}/api/accounts/zed/oauth/cancel"))
        .json(&json!({ "sessionId": zed_oauth["sessionId"].as_str().unwrap() }))
        .send()
        .await;

    // 4. Trae：捕获本机 + 导入 + 原子合并切号（严格保留无关 IDE 配置键）
    let cap_trae: Value = client
        .post(format!("{base}/api/accounts/trae/capture-local"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cap_trae["ok"], true);
    assert_eq!(cap_trae["account"]["email"], "trae.sg@example.com");

    let imp_trae: Value = client
        .post(format!("{base}/api/accounts/trae/import"))
        .json(&json!({
            "skipVerify": true,
            "rawText": serde_json::to_string(&json!({
                "email": "trae.intl2@example.com",
                "access_token": "jwt_trae_second_02",
                "refresh_token": "rt_trae_second_02",
                "region_edition": "intl"
            })).unwrap()
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imp_trae["importedCount"], 1);
    let trae_list: Value = client
        .get(format!("{base}/api/accounts/trae"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let trae2_id = trae_list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["email"] == "trae.intl2@example.com")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let sw_trae: Value = client
        .post(format!("{base}/api/accounts/trae/{trae2_id}/switch"))
        .json(&json!({ "closeRunningApp": false, "syncSeatNode": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sw_trae["ok"], true);
    let trae_raw = std::fs::read_to_string(&trae_storage).unwrap();
    assert!(trae_raw.contains("preserve-ide-id"));
    let trae_after = read_local_trae_credential(Some("intl"), Some(home)).unwrap().unwrap();
    assert_eq!(trae_after.email, "trae.intl2@example.com");
    assert_eq!(trae_after.access_token.as_deref(), Some("jwt_trae_second_02"));

    // 5. CodeBuddy：捕获本机 + 导入国内版账号 + 双端 CLI/IDE 原子切换
    let cap_cb: Value = client
        .post(format!("{base}/api/accounts/codebuddy/capture-local"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cap_cb["ok"], true);
    assert_eq!(cap_cb["account"]["email"], "cb.cn@qq.com");

    let imp_cb: Value = client
        .post(format!("{base}/api/accounts/codebuddy/import"))
        .json(&json!({
            "skipVerify": true,
            "rawText": serde_json::to_string(&json!({
                "email": "cb.corp@qq.com",
                "accessToken": "cb_at_corp_02",
                "refreshToken": "cb_rt_corp_02",
                "region_edition": "cn"
            })).unwrap()
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imp_cb["importedCount"], 1);
    let cb_list: Value = client
        .get(format!("{base}/api/accounts/codebuddy"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let cb2_id = cb_list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["email"] == "cb.corp@qq.com")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let sw_cb: Value = client
        .post(format!("{base}/api/accounts/codebuddy/{cb2_id}/switch"))
        .json(&json!({ "closeRunningApp": false, "syncSeatNode": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sw_cb["ok"], true);
    let cb_after = read_local_codebuddy_credential(Some("cn"), Some(home)).unwrap().unwrap();
    assert_eq!(cb_after.email, "cb.corp@qq.com");
    assert_eq!(cb_after.access_token.as_deref(), Some("cb_at_corp_02"));

    srv.shutdown();
}

#[tokio::test]
async fn phase4_cli_api_key_profiles_switch_and_env_injection_end_to_end() {
    let tmp_hub = tempfile::tempdir().expect("hub dir");
    let tmp_home = tempfile::tempdir().expect("home dir");

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = reqwest::Client::builder().no_proxy().build().expect("http");

    // 1. 向 DeepSeek Harness 添加 2 个 API Key 档案（第 1 个自动激活，第 2 个待切，且响应严格脱敏）
    let add1: Value = client
        .post(format!("{base}/api/accounts/deepseek-harness/add-api-key"))
        .json(&json!({
            "name": "DeepSeek 官方主力",
            "apiKey": "sk-ds-OFFICIAL_PRIMARY_1122",
            "apiBaseUrl": "https://api.deepseek.com/v1",
            "modelOverride": "deepseek-chat"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(add1["ok"], true);
    assert_eq!(add1["account"]["isActive"], true);
    assert!(!serde_json::to_string(&add1).unwrap().contains("OFFICIAL_PRIMARY_1122"));

    let add2: Value = client
        .post(format!("{base}/api/accounts/deepseek-harness/add-api-key"))
        .json(&json!({
            "name": "DeepSeek 推理中转",
            "apiKey": "sk-ds-RELAY_REASONER_8899",
            "apiBaseUrl": "https://relay.ds.example/v1",
            "modelOverride": "deepseek-reasoner"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(add2["ok"], true);
    assert_eq!(add2["account"]["isActive"], false);
    let ds2_id = add2["account"]["id"].as_str().unwrap().to_string();

    // 2. 切换至第 2 个档案，核验激活态唯一切换 + resolve_active_cli_profile_env 返回精准注参且横幅脱敏
    let sw: Value = client
        .post(format!("{base}/api/accounts/deepseek-harness/{ds2_id}/switch"))
        .json(&json!({ "launchTerminal": false, "syncSeatNode": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sw["ok"], true);

    let (env_map, banner) = srv
        .coordinator
        .resolve_active_cli_profile_env("deepseek-harness")
        .expect("resolved active deepseek env");
    assert_eq!(
        env_map.get("DEEPSEEK_API_KEY").map(String::as_str),
        Some("sk-ds-RELAY_REASONER_8899")
    );
    assert_eq!(
        env_map.get("DEEPSEEK_BASE_URL").map(String::as_str),
        Some("https://relay.ds.example/v1")
    );
    assert_eq!(
        env_map.get("DEEPSEEK_MODEL").map(String::as_str),
        Some("deepseek-reasoner")
    );
    assert!(!banner.contains("RELAY_REASONER_8899"));
    assert!(banner.contains("***8899"));

    // 3. 批量分隔符导入 Grok Build & Kimi Code 档案
    let imp_grok: Value = client
        .post(format!("{base}/api/accounts/grok-build/import"))
        .json(&json!({
            "rawText": "Grok主力|https://api.x.ai/v1|xai-GROK_TEST_KEY_4455\nhttps://relay.x.ai/v1|xai-GROK_BACKUP_6677"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imp_grok["importedCount"], 2);
    let (grok_env, _) = srv
        .coordinator
        .resolve_active_cli_profile_env("grok-build")
        .expect("grok env");
    assert_eq!(grok_env.get("XAI_API_KEY").map(String::as_str), Some("xai-GROK_TEST_KEY_4455"));

    srv.shutdown();
}

#[tokio::test]
async fn audit_security_and_reliability_regressions() {
    use aph_apps::{
        escape_pwsh_single_safe, is_allowed_https_host_suffix, is_valid_kiro_client_id_hash,
        parse_platform_import_batch, CODEBUDDY_ALLOWED_HOSTS, TRAE_ALLOWED_HOSTS,
        WINDSURF_ALLOWED_HOSTS,
    };
    use aph_core::{HubEventLogger, ProxyNode, ProxyProtocol, SubscriptionSource};

    // 1. SSRF 域名白名单与 Kiro client_id_hash 路径穿越拦截
    assert!(!is_valid_kiro_client_id_hash("../../evil"));
    assert!(!is_valid_kiro_client_id_hash("short"));
    assert!(is_valid_kiro_client_id_hash("0123456789abcdef0123456789abcdef01234567"));

    assert!(is_allowed_https_host_suffix("https://server.codeium.com", WINDSURF_ALLOWED_HOSTS));
    assert!(!is_allowed_https_host_suffix("http://127.0.0.1:8080", WINDSURF_ALLOWED_HOSTS));
    assert!(!is_allowed_https_host_suffix("https://windsurf.com.evil.com", WINDSURF_ALLOWED_HOSTS));
    assert!(is_allowed_https_host_suffix("https://api.trae.cn", TRAE_ALLOWED_HOSTS));
    assert!(!is_allowed_https_host_suffix("https://evil.example.com", TRAE_ALLOWED_HOSTS));
    assert!(is_allowed_https_host_suffix("https://www.codebuddy.ai/login", CODEBUDDY_ALLOWED_HOSTS));
    assert!(!is_allowed_https_host_suffix("https://codebuddy.ai.attacker.net/login", CODEBUDDY_ALLOWED_HOSTS));

    // 导入恶意 client_id_hash / api_server_url 时应被自动剥离，同时保留 Kiro clientId/clientSecret
    let parsed_kiro = parse_platform_import_batch(
        "kiro",
        r#"{"accessToken":"at_k","refreshToken":"rt_k","clientIdHash":"../../etc/passwd","clientId":"cid_1","clientSecret":"csec_2"}"#,
    );
    assert_eq!(parsed_kiro.len(), 1);
    assert!(!parsed_kiro[0].provider_meta.contains_key("client_id_hash"));
    assert_eq!(parsed_kiro[0].extra_secrets.get("kiro_client_id").map(String::as_str), Some("cid_1"));
    assert_eq!(parsed_kiro[0].extra_secrets.get("kiro_client_secret").map(String::as_str), Some("csec_2"));

    // 2. PowerShell 弯单引号与换行注入转义
    let escaped = escape_pwsh_single_safe("a'b\u{2018}c\u{2019}d\r\ne\0");
    assert_eq!(escaped, "a''b\u{2018}\u{2018}c\u{2019}\u{2019}de");

    // 3. VLESS 脱敏副本/指纹零 UUID 明文 + 订阅 proxy_url userinfo 脱敏 + 日志脱敏扩展
    let vless = ProxyNode {
        id: "n_vless".to_string(),
        protocol: ProxyProtocol::VLESS,
        host: "us.example.com".to_string(),
        port: 443,
        username: Some("11111111-2222-3333-4444-555555555555".to_string()),
        ..ProxyNode::default()
    };
    let redacted = vless.to_redacted_copy();
    assert!(redacted.username.is_none());
    assert!(redacted.has_credential);
    assert!(!vless.fingerprint().contains("11111111-2222"));

    let sub = SubscriptionSource {
        url: "https://sub.example.com/list?token=abc".to_string(),
        proxy_url: Some("http://alice:supersecret@127.0.0.1:7890".to_string()),
        ..SubscriptionSource::default()
    };
    let sub_dto = sub.to_public_dto();
    let masked_proxy = sub_dto.proxy_url.unwrap_or_default();
    assert!(!masked_proxy.contains("alice"));
    assert!(!masked_proxy.contains("supersecret"));

    let log_redacted = HubEventLogger::redact_secrets(
        r#"err sk-ant-api03-ABCDEF1234567890 {"api_key":"secret_val_99"} ghu_1234567890abcdef1234"#,
    );
    assert!(!log_redacted.contains("ABCDEF1234567890"));
    assert!(!log_redacted.contains("secret_val_99"));
    assert!(!log_redacted.contains("ghu_1234567890abcdef1234"));

    // 4. 启动测试 Host 验证 Sec-Fetch-Site 白名单、UTF-8 URL 防 Panic、多区服去重与 Phase 4 删号自动递补
    let data_dir = tempfile::tempdir().expect("data dir");
    let home_dir = tempfile::tempdir().expect("home dir");
    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(data_dir.path().to_path_buf()),
        custom_user_home: Some(home_dir.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = reqwest::Client::builder().no_proxy().build().expect("http");

    // 添加 2 条 DeepSeek CLI 档案
    let add1: Value = client
        .post(format!("{base}/api/accounts/deepseek-harness/add-api-key"))
        .json(&json!({ "name": "DS-1", "apiKey": "sk-ds-FIRST_KEY_1111" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id1 = add1["account"]["id"].as_str().unwrap().to_string();

    let add2: Value = client
        .post(format!("{base}/api/accounts/deepseek-harness/add-api-key"))
        .json(&json!({ "name": "DS-2", "apiKey": "sk-ds-SECOND_KEY_2222" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id2 = add2["account"]["id"].as_str().unwrap().to_string();
    assert_ne!(id1, id2);

    // Sec-Fetch-Site: same-site 与 cross-site 均应被 /secrets 拒绝 (403)，same-origin 放行 (200)
    let resp_same_site = client
        .post(format!("{base}/api/accounts/deepseek-harness/{id1}/secrets"))
        .header("Sec-Fetch-Site", "same-site")
        .send()
        .await
        .unwrap();
    assert_eq!(resp_same_site.status(), reqwest::StatusCode::FORBIDDEN);

    let resp_same_origin = client
        .post(format!("{base}/api/accounts/deepseek-harness/{id1}/secrets"))
        .header("Sec-Fetch-Site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(resp_same_origin.status(), reqwest::StatusCode::OK);

    // 删除当前激活的 DS-1 后应自动将 DS-2 递补为 active_profile
    let del_resp = client
        .delete(format!("{base}/api/accounts/deepseek-harness/{id1}"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), reqwest::StatusCode::OK);
    let (promoted_env, _) = srv
        .coordinator
        .resolve_active_cli_profile_env("deepseek-harness")
        .expect("promoted sibling env");
    assert_eq!(
        promoted_env.get("DEEPSEEK_API_KEY").map(String::as_str),
        Some("sk-ds-SECOND_KEY_2222")
    );

    // Trae 同邮箱国际版与国内版应独立共存不互相覆盖
    let imp_trae_dual: Value = client
        .post(format!("{base}/api/accounts/trae/import"))
        .json(&json!({
            "skipVerify": true,
            "rawText": serde_json::to_string(&json!([
                { "email": "same@example.com", "access_token": "tok_intl", "region_edition": "intl" },
                { "email": "same@example.com", "access_token": "tok_cn", "region_edition": "cn" }
            ])).unwrap()
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imp_trae_dual["importedCount"], 2);
    assert_eq!(imp_trae_dual["accounts"].as_array().unwrap().len(), 2);

    // UTF-8 多字节前缀检查不得触发字节切片 panic（与 server::api_open_repo 相同逻辑）
    let utf8_target = "中文测试链接中文测试链接中文测试链接中文测试链接中文测试链接";
    let prefix = "https://github.com/HeyoCode/Agent_Proxy_Hub/";
    let is_prefix_match = utf8_target
        .as_bytes()
        .get(..prefix.len())
        .is_some_and(|b| b.eq_ignore_ascii_case(prefix.as_bytes()));
    assert!(!is_prefix_match);

    srv.shutdown();
}

#[tokio::test]
async fn rt_anti_expiry_disk_absorption_rotated_writeback_and_per_account_mutex() {
    use aph_apps::{
        read_local_codex_credential, write_local_codex_credential, LocalPlatformCredential,
        PLATFORM_CODEX,
    };
    use aph_core::ManagedAccount;
    use aph_host::multi_accounts_api::{
        absorb_fresher_local_cred_for_account, sync_rotated_token_to_local_disk_if_active,
    };

    let now = chrono::Utc::now().timestamp();
    let data_dir = tempfile::tempdir().expect("data dir");
    let home_dir = tempfile::tempdir().expect("home dir");
    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(data_dir.path().to_path_buf()),
        custom_user_home: Some(home_dir.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
    })
    .await
    .expect("start hub");

    // 1. 磁盘比新吸收：本机 CLI 已轮换出更新的 RT，Hub 刷新前应吸收磁盘最新 RT，不拿旧 RT 撞车
    let mut vault_acct = ManagedAccount {
        id: "acct_codex_rot".to_string(),
        platform: PLATFORM_CODEX.to_string(),
        email: "rotate@openai.example".to_string(),
        auth_mode: "oauth".to_string(),
        access_token: Some("at_vault_old".to_string()),
        refresh_token: Some("rt_vault_old".to_string()),
        expiry_timestamp: now + 600,
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    let fresher_disk = LocalPlatformCredential {
        platform: PLATFORM_CODEX.to_string(),
        auth_mode: "oauth".to_string(),
        email: "rotate@openai.example".to_string(),
        access_token: Some("at_disk_newer".to_string()),
        refresh_token: Some("rt_disk_newer".to_string()),
        expiry_timestamp: now + 3600,
        ..LocalPlatformCredential::default()
    };
    assert!(absorb_fresher_local_cred_for_account(
        PLATFORM_CODEX,
        &mut vault_acct,
        &fresher_disk
    ));
    assert_eq!(vault_acct.refresh_token.as_deref(), Some("rt_disk_newer"));
    assert_eq!(vault_acct.access_token.as_deref(), Some("at_disk_newer"));

    // 磁盘比保险库更旧时，拒绝回滚覆盖保险库新 RT
    let stale_disk = LocalPlatformCredential {
        platform: PLATFORM_CODEX.to_string(),
        auth_mode: "oauth".to_string(),
        email: "rotate@openai.example".to_string(),
        access_token: Some("at_disk_stale".to_string()),
        refresh_token: Some("rt_disk_stale".to_string()),
        expiry_timestamp: now + 100,
        ..LocalPlatformCredential::default()
    };
    assert!(!absorb_fresher_local_cred_for_account(
        PLATFORM_CODEX,
        &mut vault_acct,
        &stale_disk
    ));
    assert_eq!(vault_acct.refresh_token.as_deref(), Some("rt_disk_newer"));

    // 2. 激活号 RT 轮换后立即原子回写本机 ~/.codex/auth.json
    write_local_codex_credential(&vault_acct, Some(home_dir.path())).expect("seed local codex");
    let prev_rt = vault_acct.refresh_token.clone();
    let prev_at = vault_acct.access_token.clone();
    vault_acct.refresh_token = Some("rt_hub_rotated_v3".to_string());
    vault_acct.access_token = Some("at_hub_rotated_v3".to_string());
    vault_acct.expiry_timestamp = now + 7200;

    let synced = sync_rotated_token_to_local_disk_if_active(
        &srv.coordinator,
        PLATFORM_CODEX,
        &vault_acct,
        prev_rt.as_deref(),
        prev_at.as_deref(),
    );
    assert!(synced);
    let disk_after = read_local_codex_credential(Some(home_dir.path()))
        .expect("read codex")
        .expect("codex cred");
    assert_eq!(disk_after.refresh_token.as_deref(), Some("rt_hub_rotated_v3"));
    assert_eq!(disk_after.access_token.as_deref(), Some("at_hub_rotated_v3"));

    // 3. 单账号互斥锁验证：同一账号 ID 返回同一把异步互斥锁，不同账号不互锁
    let l1 = srv.coordinator.account_refresh_lock("acct_a");
    let l2 = srv.coordinator.account_refresh_lock("acct_a");
    let l3 = srv.coordinator.account_refresh_lock("acct_b");
    assert!(std::sync::Arc::ptr_eq(&l1, &l2));
    assert!(!std::sync::Arc::ptr_eq(&l1, &l3));

    srv.shutdown();
}
