use aph_host::{start_hub_server, HubHostOptions};
use axum::routing::{get, post};
use axum::{Json, Router};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::net::TcpListener;

fn authed_client(token: &str) -> Client {
    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static("x-aph-token"),
        HeaderValue::from_str(token).expect("valid token header"),
    );
    Client::builder()
        .no_proxy()
        .default_headers(headers)
        .build()
        .expect("authed http client")
}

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
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub server");

    {
        let mut ep = srv.coordinator.oauth_endpoint_override.lock().unwrap();
        *ep = Some((format!("{mock_base}/token"), format!("{mock_base}/userinfo")));
    }

    let base = srv.base_url();
    let client = authed_client(srv.api_token());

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
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = authed_client(srv.api_token());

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
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = authed_client(srv.api_token());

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
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = authed_client(srv.api_token());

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
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = authed_client(srv.api_token());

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
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = authed_client(srv.api_token());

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
        ..HubHostOptions::default()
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

#[tokio::test]
async fn account_export_formats_security_and_encrypted_roundtrip_e2e() {
    use aph_core::{AccountQuotaBucket, AccountQuotaSnapshot, HubStateStore, ManagedAccount};

    let tmp_hub = tempfile::tempdir().expect("hub dir");
    let tmp_home = tempfile::tempdir().expect("home dir");

    // 预置全禁用席位状态，确保非只读模式测试绝不绑定 1789x 端口干扰宿主进程
    let store = HubStateStore::new(Some(tmp_hub.path())).expect("init store");
    let mut init_doc = store.load_or_create_default().expect("default doc");
    for s in &mut init_doc.seats {
        s.enabled = false;
    }

    let mut agy = ManagedAccount {
        id: "acct_exp_agy".to_string(),
        platform: "antigravity".to_string(),
        email: "alice.export@gmail.com".to_string(),
        display_name: Some("Alice Export".to_string()),
        label: Some("主力号".to_string()),
        source: "oauth".to_string(),
        auth_mode: "oauth".to_string(),
        plan_tier: Some("ULTRA".to_string()),
        membership_expires_at: Some("2027-05-20".to_string()),
        refresh_token: Some("1//0g_EXPORT_E2E_AGY_REFRESH_TOKEN".to_string()),
        access_token: Some("ya29.SHORT_LIVED_AGY_AT".to_string()),
        id_token: Some("eyJ.agy.idtoken.e2e".to_string()),
        expiry_timestamp: 1_900_000_000,
        account_password: Some("ExportPwd#2026".to_string()),
        recovery_email: Some("recover.alice@outlook.com".to_string()),
        totp_secret: Some("JBSWY3DPEHPK3PXP".to_string()),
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
                    remaining_percent: 91,
                    ..Default::default()
                },
                AccountQuotaBucket {
                    key: "gemini:weekly".to_string(),
                    label: "Gemini 7d".to_string(),
                    period: Some("weekly".to_string()),
                    remaining_percent: 73,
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
        id: "acct_exp_cur".to_string(),
        platform: "cursor".to_string(),
        email: "=HYPERLINK(\"http://evil\")@bad.test".to_string(),
        label: Some("+SUM(1,2) 恶意公式测试".to_string()),
        source: "local".to_string(),
        auth_mode: "oauth".to_string(),
        plan_tier: Some("PRO".to_string()),
        refresh_token: None,
        access_token: Some("eyJhbGciOiJIUzI1NiJ9.cursor_persistent_token.sig".to_string()),
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    cursor
        .provider_meta
        .insert("auth_id".to_string(), "auth0|cursor_e2e".to_string());

    let mut kiro = ManagedAccount {
        id: "acct_exp_kiro".to_string(),
        platform: "kiro".to_string(),
        email: "builder.e2e@aws.dev".to_string(),
        source: "device_code".to_string(),
        auth_mode: "device_code".to_string(),
        refresh_token: Some("aor_kiro_e2e_rt_123456".to_string()),
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    kiro.provider_meta
        .insert("idc_region".to_string(), "us-east-1".to_string());
    kiro.set_extra_secret_field("kiro_client_id", Some("kiro_cid_e2e".to_string()));
    kiro.set_extra_secret_field("kiro_client_secret", Some("kiro_csec_e2e_secret".to_string()));

    let mut deepseek = ManagedAccount {
        id: "acct_exp_ds".to_string(),
        platform: "deepseek-harness".to_string(),
        email: "DeepSeek 专线 Key".to_string(),
        label: Some("DeepSeek 专线 Key".to_string()),
        source: "api_key".to_string(),
        auth_mode: "api_key".to_string(),
        plan_tier: Some("API KEY".to_string()),
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    deepseek.set_api_key_secret(Some("sk-deepseek-e2e-live-key-9999".to_string()));
    deepseek.provider_meta.insert(
        "api_base_url".to_string(),
        "https://api.deepseek.com/v1".to_string(),
    );

    init_doc.accounts = vec![agy, cursor, kiro, deepseek];
    store.save(&init_doc).expect("save seeded doc");

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: None,
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = authed_client(srv.api_token());

    // 1. 安全红线：Sec-Fetch-Site: cross-site 访问导出接口必须返回 403 Forbidden
    let cross_site_resp = client
        .post(format!("{base}/api/accounts/export"))
        .header("Sec-Fetch-Site", "cross-site")
        .json(&json!({
            "scope": "all",
            "format": "json",
            "secretLevel": "full"
        }))
        .send()
        .await
        .expect("cross-site export");
    assert_eq!(cross_site_resp.status().as_u16(), 403);

    // 2. 安全红线：reveal 接口拒绝路径穿越和非法扩展名
    for bad_name in ["../secret.json", "aph-accounts-all.exe", "C:\\Windows\\win.ini"] {
        let bad_reveal = client
            .post(format!("{base}/api/accounts/export/reveal"))
            .header("Sec-Fetch-Site", "same-origin")
            .json(&json!({ "fileName": bad_name }))
            .send()
            .await
            .expect("bad reveal");
        assert_eq!(bad_reveal.status().as_u16(), 400);
    }

    // 3. 按勾选子集导出（模拟主列表复选框勾选 2 个跨平台账号）
    let sel_resp = client
        .post(format!("{base}/api/accounts/export"))
        .header("Sec-Fetch-Site", "same-origin")
        .json(&json!({
            "scope": "selected",
            "accountIds": ["acct_exp_agy", "acct_exp_ds"],
            "format": "json",
            "secretLevel": "full",
            "saveToDisk": false
        }))
        .send()
        .await
        .expect("selected export");
    assert_eq!(sel_resp.status().as_u16(), 200);
    let cc = sel_resp
        .headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(cc.contains("no-store"));
    let sel_json: Value = sel_resp.json().await.expect("sel json");
    assert_eq!(sel_json["count"], 2);
    assert!(sel_json["content"].as_str().unwrap().contains("1//0g_EXPORT_E2E_AGY_REFRESH_TOKEN"));
    assert!(sel_json["content"].as_str().unwrap().contains("sk-deepseek-e2e-live-key-9999"));
    assert!(!sel_json["content"].as_str().unwrap().contains("kiro_csec_e2e_secret"));
    // 遮罩预览绝不可暴露真实明文密钥
    assert!(!sel_json["maskedPreview"].as_str().unwrap().contains("ExportPwd#2026"));
    assert!(!sel_json["maskedPreview"].as_str().unwrap().contains("sk-deepseek-e2e-live-key-9999"));

    // 4. CSV 安全脱敏台账 + UTF-8 BOM + 公式注入转义 + 受控隔离下载目录原子落盘
    let csv_resp: Value = client
        .post(format!("{base}/api/accounts/export"))
        .header("Sec-Fetch-Site", "same-origin")
        .json(&json!({
            "scope": "all",
            "format": "csv",
            "secretLevel": "redacted",
            "maskEmails": true,
            "saveToDisk": true
        }))
        .send()
        .await
        .expect("csv export")
        .json()
        .await
        .expect("csv json");
    assert_eq!(csv_resp["ok"], true);
    assert_eq!(csv_resp["count"], 4);
    let saved_csv_path = std::path::PathBuf::from(csv_resp["savedPath"].as_str().expect("savedPath"));
    assert!(saved_csv_path.is_file());
    assert!(saved_csv_path.starts_with(tmp_home.path().join("Downloads")));
    let disk_csv = std::fs::read_to_string(&saved_csv_path).expect("read saved csv");
    assert!(disk_csv.starts_with('\u{FEFF}'));
    assert!(disk_csv.contains("'+SUM(1,2) 恶意公式测试"));
    assert!(disk_csv.contains("'=H***@bad.test"));
    assert!(disk_csv.contains("91%"));
    assert!(disk_csv.contains("73%"));
    for leak in [
        "1//0g_EXPORT_E2E_AGY_REFRESH_TOKEN",
        "ExportPwd#2026",
        "JBSWY3DPEHPK3PXP",
        "cursor_persistent_token",
        "kiro_csec_e2e_secret",
        "sk-deepseek-e2e-live-key-9999",
        "alice.export@gmail.com",
    ] {
        assert!(!disk_csv.contains(leak), "脱敏 CSV 绝不能泄露 {leak}");
    }

    // 5. 全平台 .aphbak AES-256-GCM 加密备份包：导出 -> 清空账号池 -> 预览口令提示 -> 解密无损回导
    let bak_resp: Value = client
        .post(format!("{base}/api/accounts/export"))
        .header("Sec-Fetch-Site", "same-origin")
        .json(&json!({
            "scope": "all",
            "format": "aphbak",
            "secretLevel": "full",
            "passphrase": "export-e2e-pass-2026",
            "saveToDisk": true
        }))
        .send()
        .await
        .expect("aphbak export")
        .json()
        .await
        .expect("aphbak json");
    assert_eq!(bak_resp["ok"], true);
    assert_eq!(bak_resp["count"], 4);
    let bak_content = bak_resp["content"].as_str().expect("aphbak content").to_string();
    assert!(bak_content.contains("aph-accounts-encrypted-v1"));
    assert!(!bak_content.contains("ExportPwd#2026"));
    assert!(!bak_content.contains("sk-deepseek-e2e-live-key-9999"));

    // 清空现有全部账号，模拟新设备恢复
    {
        let mut doc = srv.coordinator.doc.lock().unwrap();
        doc.accounts.clear();
        let _ = srv.coordinator.store.save(&doc);
    }

    // 5a. 不带口令预览应提示需要解密口令
    let prev_need_pass: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-preview"))
        .json(&json!({ "rawText": bak_content }))
        .send()
        .await
        .expect("preview need pass")
        .json()
        .await
        .expect("preview json");
    assert_eq!(prev_need_pass["requiresPassphrase"], true);
    assert_eq!(prev_need_pass["encryptedBackup"], true);

    // 5b. 错误口令预览应给出明确 decryptError
    let prev_bad_pass: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-preview"))
        .json(&json!({ "rawText": bak_content, "passphrase": "wrong-password" }))
        .send()
        .await
        .expect("preview bad pass")
        .json()
        .await
        .expect("preview bad json");
    assert_eq!(prev_bad_pass["requiresPassphrase"], true);
    assert!(prev_bad_pass["decryptError"].as_str().unwrap_or("").contains("口令不正确"));

    // 5c. 正确口令预览应无损识别 4 个跨平台账号
    let prev_ok: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-preview"))
        .json(&json!({ "rawText": bak_content, "passphrase": "export-e2e-pass-2026" }))
        .send()
        .await
        .expect("preview ok")
        .json()
        .await
        .expect("preview ok json");
    assert_eq!(prev_ok["isBundle"], true);
    assert_eq!(prev_ok["encryptedBackup"], true);
    assert_eq!(prev_ok["requiresPassphrase"], false);
    assert_eq!(prev_ok["validCount"], 4);
    assert_eq!(prev_ok["platforms"].as_array().unwrap().len(), 4);

    // 5d. 一键解密并跨平台分发还原
    let restored: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-rt"))
        .json(&json!({
            "rawText": bak_content,
            "passphrase": "export-e2e-pass-2026",
            "skipVerify": true
        }))
        .send()
        .await
        .expect("restore aphbak")
        .json()
        .await
        .expect("restore json");
    assert_eq!(restored["importedCount"], 4);
    assert_eq!(restored["failedCount"], 0);
    assert_eq!(restored["crossPlatform"], true);
    assert_eq!(restored["encryptedBackup"], true);

    // 校验 4 个平台账号所有字段 100% 还原
    {
        let doc = srv.coordinator.doc.lock().unwrap();
        assert_eq!(doc.accounts.len(), 4);
        let r_agy = doc.accounts.iter().find(|a| a.platform == "antigravity").expect("restored agy");
        assert_eq!(r_agy.email, "alice.export@gmail.com");
        assert_eq!(r_agy.refresh_token.as_deref(), Some("1//0g_EXPORT_E2E_AGY_REFRESH_TOKEN"));
        assert_eq!(r_agy.id_token.as_deref(), Some("eyJ.agy.idtoken.e2e"));
        assert_eq!(r_agy.account_password.as_deref(), Some("ExportPwd#2026"));
        assert_eq!(r_agy.recovery_email.as_deref(), Some("recover.alice@outlook.com"));
        assert_eq!(r_agy.totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));
        assert_eq!(r_agy.plan_tier.as_deref(), Some("ULTRA"));
        assert_eq!(r_agy.membership_expires_at.as_deref(), Some("2027-05-20"));

        let r_cur = doc.accounts.iter().find(|a| a.platform == "cursor").expect("restored cursor");
        assert_eq!(
            r_cur.access_token.as_deref(),
            Some("eyJhbGciOiJIUzI1NiJ9.cursor_persistent_token.sig")
        );
        assert_eq!(r_cur.provider_meta.get("auth_id").map(String::as_str), Some("auth0|cursor_e2e"));

        let r_kiro = doc.accounts.iter().find(|a| a.platform == "kiro").expect("restored kiro");
        assert_eq!(r_kiro.refresh_token.as_deref(), Some("aor_kiro_e2e_rt_123456"));
        assert_eq!(r_kiro.provider_meta.get("idc_region").map(String::as_str), Some("us-east-1"));
        assert_eq!(r_kiro.extra_secret_field("kiro_client_id").as_deref(), Some("kiro_cid_e2e"));
        assert_eq!(
            r_kiro.extra_secret_field("kiro_client_secret").as_deref(),
            Some("kiro_csec_e2e_secret")
        );

        let r_ds = doc
            .accounts
            .iter()
            .find(|a| a.platform == "deepseek-harness")
            .expect("restored deepseek");
        assert_eq!(r_ds.api_key_secret().as_deref(), Some("sk-deepseek-e2e-live-key-9999"));
        assert_eq!(
            r_ds.provider_meta.get("api_base_url").map(String::as_str),
            Some("https://api.deepseek.com/v1")
        );
    }

    srv.shutdown();

    // 6. 验证预览只读模式（verify_port: Some(0)）严禁导出含密凭据，仅放行安全脱敏台账
    let ro_srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start readonly hub");
    let ro_base = ro_srv.base_url();
    let ro_client = authed_client(ro_srv.api_token());

    let ro_full = ro_client
        .post(format!("{ro_base}/api/accounts/export"))
        .header("Sec-Fetch-Site", "same-origin")
        .json(&json!({ "scope": "all", "format": "json", "secretLevel": "full" }))
        .send()
        .await
        .expect("ro full");
    assert_eq!(ro_full.status().as_u16(), 403);

    let ro_safe = ro_client
        .post(format!("{ro_base}/api/accounts/export"))
        .header("Sec-Fetch-Site", "same-origin")
        .json(&json!({ "scope": "all", "format": "csv", "secretLevel": "redacted" }))
        .send()
        .await
        .expect("ro safe");
    assert_eq!(ro_safe.status().as_u16(), 200);

    ro_srv.shutdown();
}

#[tokio::test]
async fn antigravity_verification_lifecycle_auto_onboard_switch_guard_and_recovery() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    let tmp_hub = tempfile::tempdir().expect("tmp hub");
    let tmp_home = tempfile::tempdir().expect("tmp home");
    let (mock_oauth_base, mock_oauth_handle) = spawn_mock_google_oauth_server().await;

    // 可编程 Mock Cloud Code 服务端：
    // mode = "verify_required" | "onboard_then_healthy" | "region_blocked" | "healthy"
    let cc_mode = Arc::new(Mutex::new("verify_required".to_string()));
    let onboard_calls = Arc::new(AtomicUsize::new(0));
    let cc_mode_load = Arc::clone(&cc_mode);
    let cc_mode_onboard = Arc::clone(&cc_mode);
    let onboard_calls_load = Arc::clone(&onboard_calls);
    let onboard_calls_post = Arc::clone(&onboard_calls);
    let cc_mode_quota = Arc::clone(&cc_mode);

    let cc_app = Router::new()
        .route(
            "/v1internal:loadCodeAssist",
            post(move || {
                let mode = cc_mode_load.lock().unwrap().clone();
                let onboarded = onboard_calls_load.load(Ordering::SeqCst) > 0;
                async move {
                    match mode.as_str() {
                        "verify_required" => (
                            axum::http::StatusCode::FORBIDDEN,
                            Json(json!({
                                "error": {
                                    "code": 403,
                                    "message": "Please verify your Google account to use Cloud Code.",
                                    "status": "PERMISSION_DENIED",
                                    "details": [{
                                        "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                                        "reason": "VALIDATION_REQUIRED",
                                        "metadata": {
                                            "validation_url": "https://accounts.google.com/v3/signin/verify?id=demo123"
                                        }
                                    }]
                                }
                            })),
                        ),
                        "region_blocked" => (
                            axum::http::StatusCode::FORBIDDEN,
                            Json(json!({
                                "error": {
                                    "code": 403,
                                    "message": "Location is not supported.",
                                    "details": [{
                                        "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                                        "reason": "REGION_NOT_SUPPORTED"
                                    }]
                                }
                            })),
                        ),
                        "onboard_then_healthy" if !onboarded => (
                            axum::http::StatusCode::OK,
                            Json(json!({
                                "allowedTiers": [
                                    { "id": "free-tier", "isDefault": true }
                                ]
                            })),
                        ),
                        _ => (
                            axum::http::StatusCode::OK,
                            Json(json!({
                                "currentTier": { "id": "pro-tier", "name": "Google AI Pro" },
                                "cloudaicompanionProject": "proj-agy-demo"
                            })),
                        ),
                    }
                }
            }),
        )
        .route(
            "/v1internal:onboardUser",
            post(move || {
                let _mode = cc_mode_onboard.lock().unwrap().clone();
                onboard_calls_post.fetch_add(1, Ordering::SeqCst);
                async move {
                    (
                        axum::http::StatusCode::OK,
                        Json(json!({
                            "done": true,
                            "response": {
                                "cloudaicompanionProject": "proj-agy-demo"
                            }
                        })),
                    )
                }
            }),
        )
        .route(
            "/v1internal:retrieveUserQuotaSummary",
            post(move || {
                let mode = cc_mode_quota.lock().unwrap().clone();
                async move {
                    if mode == "verify_required" || mode == "region_blocked" {
                        (
                            axum::http::StatusCode::FORBIDDEN,
                            Json(json!({ "error": { "code": 403, "message": "Forbidden" } })),
                        )
                    } else {
                        (
                            axum::http::StatusCode::OK,
                            Json(json!({
                                "buckets": [
                                    { "bucketId": "gemini:5h", "remainingFraction": 0.85 },
                                    { "bucketId": "gemini:weekly", "remainingFraction": 0.92 },
                                    { "bucketId": "3p:5h", "remainingFraction": 0.70 },
                                    { "bucketId": "3p:weekly", "remainingFraction": 0.80 }
                                ]
                            })),
                        )
                    }
                }
            }),
        );

    let cc_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock cc");
    let cc_port = cc_listener.local_addr().unwrap().port();
    let cc_handle = tokio::spawn(async move {
        let _ = axum::serve(cc_listener, cc_app).await;
    });
    let mock_cc_base = format!("http://127.0.0.1:{cc_port}");

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: None,
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub server");

    {
        let mut ep = srv.coordinator.oauth_endpoint_override.lock().unwrap();
        *ep = Some((
            format!("{mock_oauth_base}/token"),
            format!("{mock_oauth_base}/userinfo"),
        ));
        let mut cc_ep = srv.coordinator.cloudcode_endpoint_override.lock().unwrap();
        *cc_ep = Some(mock_cc_base.clone());
    }

    let base = srv.base_url();
    let client = authed_client(srv.api_token());

    // 1. 导入即自动识别 403 VALIDATION_REQUIRED，绝不再伪装成绿灯 valid
    let raw_line = "verify.user@gmail.com----VerifyPass#99----rec@outlook.com----JBSWY3DPEHPK3PXP----1//0gVerifyFlowRT1234567890";
    let imp: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-rt"))
        .json(&json!({ "rawText": raw_line }))
        .send()
        .await
        .expect("import verify acct")
        .json()
        .await
        .expect("import json");
    assert_eq!(imp["importedCount"], 1);
    let accts = imp["accounts"].as_array().expect("accounts");
    assert_eq!(accts.len(), 1);
    let acct_id = accts[0]["id"].as_str().unwrap().to_string();
    assert_eq!(accts[0]["status"], "verify_required");
    assert_eq!(
        accts[0]["verifyUrl"],
        "https://accounts.google.com/v3/signin/verify?id=demo123"
    );
    assert_eq!(accts[0]["verifyReason"], "VALIDATION_REQUIRED");

    // 2. 导出接口 onlyValid=true 精准排除待验证号；onlyValid=false 完整保留状态供台账盘点
    let exp_only_valid = client
        .post(format!("{base}/api/accounts/export"))
        .header("Sec-Fetch-Site", "same-origin")
        .json(&json!({
            "scope": "platform",
            "platform": "antigravity",
            "onlyValid": true,
            "format": "json",
            "secretLevel": "redacted"
        }))
        .send()
        .await
        .expect("export onlyValid");
    assert_eq!(exp_only_valid.status().as_u16(), 400);

    let exp_all: Value = client
        .post(format!("{base}/api/accounts/export"))
        .header("Sec-Fetch-Site", "same-origin")
        .json(&json!({
            "scope": "platform",
            "platform": "antigravity",
            "onlyValid": false,
            "format": "json",
            "secretLevel": "redacted"
        }))
        .send()
        .await
        .expect("export all")
        .json()
        .await
        .expect("export all json");
    assert_eq!(exp_all["count"], 1);
    assert!(exp_all["content"].as_str().unwrap().contains("verify_required"));

    // 3. 切号前无损预检拦截：默认不带 forceSwitch 返回 412 且不覆盖本机凭据文件
    let token_file = tmp_home
        .path()
        .join(".gemini")
        .join("jetski-standalone-oauth-token");
    let sw_blocked = client
        .post(format!("{base}/api/accounts/antigravity/{acct_id}/switch"))
        .json(&json!({ "autoRestart": false, "syncSeatNode": true }))
        .send()
        .await
        .expect("switch blocked");
    assert_eq!(sw_blocked.status().as_u16(), 412);
    let sw_blocked_json: Value = sw_blocked.json().await.expect("blocked json");
    assert_eq!(sw_blocked_json["verifyRequired"], true);
    assert!(!token_file.exists());

    // 4. /verify-browser 跨站请求严格返回 403
    let cross_site = client
        .post(format!("{base}/api/accounts/antigravity/{acct_id}/verify-browser"))
        .header("Sec-Fetch-Site", "cross-site")
        .json(&json!({ "mode": "verify" }))
        .send()
        .await
        .expect("cross-site verify-browser");
    assert_eq!(cross_site.status().as_u16(), 403);

    // 5. 模拟用户完成验证且账号需新号静默 onboardUser -> 刷新复检自动开通并转绿清空 verifyUrl
    *cc_mode.lock().unwrap() = "onboard_then_healthy".to_string();
    let ref_resp: Value = client
        .post(format!("{base}/api/accounts/antigravity/{acct_id}/refresh"))
        .send()
        .await
        .expect("refresh after verify")
        .json()
        .await
        .expect("refresh json");
    assert_eq!(ref_resp["ok"], true);
    assert_eq!(onboard_calls.load(Ordering::SeqCst), 1);
    assert_eq!(ref_resp["account"]["status"], "valid");
    assert!(ref_resp["account"]["verifyUrl"].is_null());
    assert!(ref_resp["account"]["verifyReason"].is_null());
    assert_eq!(
        ref_resp["account"]["quota"]["buckets"]
            .as_array()
            .map(|b| b.len()),
        Some(4)
    );

    // 6. 切号成功后模拟运行中途突然触发 REGION_NOT_SUPPORTED -> 智能准实时刷新秒级自动捕获
    let sw_ok = client
        .post(format!("{base}/api/accounts/antigravity/{acct_id}/switch"))
        .json(&json!({ "autoRestart": false, "syncSeatNode": true }))
        .send()
        .await
        .expect("switch ok");
    assert_eq!(sw_ok.status().as_u16(), 200);
    assert!(token_file.is_file());

    // 将上次配额同步时间回调至 60 秒前以通过防抖窗口
    {
        let mut d = srv.coordinator.doc.lock().unwrap();
        if let Some(a) = d.accounts.iter_mut().find(|a| a.id == acct_id) {
            if let Some(ref mut q) = a.quota {
                q.fetched_at = Some(chrono::Local::now().fixed_offset() - chrono::Duration::seconds(120));
            }
        }
    }
    *cc_mode.lock().unwrap() = "region_blocked".to_string();
    let captured = aph_host::accounts_api::refresh_active_agy_account_smart(&srv.coordinator, 15).await;
    assert!(captured, "smart watcher should capture mid-session region_blocked");

    let after_smart: Value = client
        .get(format!("{base}/api/accounts/antigravity"))
        .send()
        .await
        .expect("list after smart")
        .json()
        .await
        .expect("list json");
    assert_eq!(after_smart["accounts"][0]["status"], "region_blocked");
    assert_eq!(after_smart["accounts"][0]["verifyReason"], "REGION_NOT_SUPPORTED");

    srv.shutdown();

    // 7. 验证只读模式 (verify_port: Some(0)) 禁止拉起外部验证浏览器
    let ro_srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start ro hub");
    let ro_client = authed_client(ro_srv.api_token());
    let ro_resp = ro_client
        .post(format!("{}/api/accounts/antigravity/{acct_id}/verify-browser", ro_srv.base_url()))
        .header("Sec-Fetch-Site", "same-origin")
        .json(&json!({ "mode": "verify" }))
        .send()
        .await
        .expect("ro verify-browser");
    assert_eq!(ro_resp.status().as_u16(), 403);

    ro_srv.shutdown();
    cc_handle.abort();
    mock_oauth_handle.abort();
}

#[tokio::test]
async fn ephemeral_verify_proxy_forwards_via_node_enforces_fail_close_and_blocks_loopback_ssrf() {
    use aph_core::{IsolationSettings, ProxyNode, ProxyProtocol};
    use aph_host::verify_browser::start_ephemeral_verify_proxy;
    use aph_net::{CleanDnsResolver, PhysicalNicManager, UpstreamConnector};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    // 1. 启动 Mock 目标 TCP 回显服务
    let echo_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind echo");
    let echo_port = echo_listener.local_addr().unwrap().port();
    let echo_handle = tokio::spawn(async move {
        if let Ok((mut s, _)) = echo_listener.accept().await {
            let mut buf = [0u8; 64];
            if let Ok(n) = s.read(&mut buf).await {
                let _ = s.write_all(&buf[..n]).await;
            }
        }
    });

    // 2. 启动 Mock 上游 HTTP CONNECT 代理节点
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind upstream proxy");
    let upstream_port = upstream_listener.local_addr().unwrap().port();
    let upstream_handle = tokio::spawn(async move {
        if let Ok((mut c, _)) = upstream_listener.accept().await {
            let mut req_buf = vec![0u8; 512];
            let n = c.read(&mut req_buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&req_buf[..n]);
            let target = head
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("")
                .to_string();
            if let Ok(mut dst) = TcpStream::connect(&target).await {
                let _ = c
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await;
                let _ = tokio::io::copy_bidirectional(&mut c, &mut dst).await;
            }
        }
    });

    let nic = Arc::new(PhysicalNicManager::new(None));
    let dns = Arc::new(CleanDnsResolver::new(Arc::clone(&nic)));
    let connector = Arc::new(UpstreamConnector::new(nic, dns, None));
    let iso = IsolationSettings::default();

    // 场景 A：生产模式 (allow_loopback_target = false) 严格拦截对本机环回地址的 SSRF CONNECT
    let online_node = ProxyNode {
        id: "node_mock_up".to_string(),
        name: "Mock 上游节点".to_string(),
        protocol: ProxyProtocol::HTTP,
        host: "127.0.0.1".to_string(),
        port: upstream_port as i32,
        ..ProxyNode::default()
    };
    let prod_proxy = start_ephemeral_verify_proxy(
        Arc::clone(&connector),
        online_node.clone(),
        None,
        iso.clone(),
        false,
    )
    .await
    .expect("start prod ephemeral proxy");
    {
        let mut s = TcpStream::connect(format!("127.0.0.1:{}", prod_proxy.port))
            .await
            .expect("connect prod proxy");
        s.write_all(b"CONNECT 127.0.0.1:17880 HTTP/1.1\r\nHost: 127.0.0.1:17880\r\n\r\n")
            .await
            .unwrap();
        let mut resp = vec![0u8; 256];
        let n = s.read(&mut resp).await.unwrap();
        let resp_str = String::from_utf8_lossy(&resp[..n]);
        assert!(resp_str.starts_with("HTTP/1.1 403"), "expected 403 SSRF block, got {resp_str}");
    }
    prod_proxy.shutdown();

    // 场景 B：经在线 Mock 上游节点转发 CONNECT 隧道并成功回显数据
    let tunnel_proxy = start_ephemeral_verify_proxy(
        Arc::clone(&connector),
        online_node,
        None,
        iso.clone(),
        true,
    )
    .await
    .expect("start tunnel proxy");
    {
        let mut s = TcpStream::connect(format!("127.0.0.1:{}", tunnel_proxy.port))
            .await
            .expect("connect tunnel proxy");
        let req = format!(
            "CONNECT 127.0.0.1:{echo_port} HTTP/1.1\r\nHost: 127.0.0.1:{echo_port}\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut head = vec![0u8; 256];
        let n = s.read(&mut head).await.unwrap();
        let head_str = String::from_utf8_lossy(&head[..n]);
        assert!(
            head_str.starts_with("HTTP/1.1 200"),
            "expected 200 Connection Established, got {head_str}"
        );
        s.write_all(b"PING-VERIFY-TUNNEL").await.unwrap();
        let mut echoed = vec![0u8; 64];
        let en = s.read(&mut echoed).await.unwrap();
        assert_eq!(&echoed[..en], b"PING-VERIFY-TUNNEL");
    }
    tunnel_proxy.shutdown();

    // 场景 C：上游节点离线时严格 Fail-Close 返回 502 Bad Gateway，绝不直连
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.expect("alloc dead port");
    let dead_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener);

    let offline_node = ProxyNode {
        id: "node_offline".to_string(),
        name: "离线测试节点".to_string(),
        protocol: ProxyProtocol::HTTP,
        host: "127.0.0.1".to_string(),
        port: dead_port as i32,
        ..ProxyNode::default()
    };
    let fail_close_proxy = start_ephemeral_verify_proxy(
        Arc::clone(&connector),
        offline_node,
        None,
        iso,
        true,
    )
    .await
    .expect("start fail-close proxy");
    {
        let mut s = TcpStream::connect(format!("127.0.0.1:{}", fail_close_proxy.port))
            .await
            .expect("connect fail-close proxy");
        let req = format!(
            "CONNECT 127.0.0.1:{echo_port} HTTP/1.1\r\nHost: 127.0.0.1:{echo_port}\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut resp = vec![0u8; 256];
        let n = s.read(&mut resp).await.unwrap();
        let resp_str = String::from_utf8_lossy(&resp[..n]);
        assert!(
            resp_str.starts_with("HTTP/1.1 502"),
            "expected 502 Fail-Close when upstream node is dead, got {resp_str}"
        );
    }
    fail_close_proxy.shutdown();

    echo_handle.abort();
    upstream_handle.abort();
}

#[tokio::test]
async fn seat_relay_validation_and_main_switch_auto_conflict_resolution() {
    use aph_core::{ProxyNode, ProxyProtocol};
    let tmp_hub = tempfile::tempdir().expect("tmp hub");
    let tmp_home = tempfile::tempdir().expect("tmp home");
    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");
    let base = srv.base_url();

    // 注入测试节点：SOCKS5-A、SOCKS5-B、HTTP-R、Hysteria2-L
    {
        let mut d = srv.coordinator.doc.lock().unwrap();
        d.nodes.push(ProxyNode {
            id: "n_s5_a".to_string(),
            name: "日本家宽 SOCKS5".to_string(),
            protocol: ProxyProtocol::SOCKS5,
            host: "127.0.0.1".to_string(),
            port: 10801,
            enabled: true,
            ..ProxyNode::default()
        });
        d.nodes.push(ProxyNode {
            id: "n_s5_b".to_string(),
            name: "日本高速 SOCKS5 中转".to_string(),
            protocol: ProxyProtocol::SOCKS5,
            host: "127.0.0.1".to_string(),
            port: 10802,
            enabled: true,
            ..ProxyNode::default()
        });
        d.nodes.push(ProxyNode {
            id: "n_http_r".to_string(),
            name: "纯 TCP HTTP 中转".to_string(),
            protocol: ProxyProtocol::HTTP,
            host: "127.0.0.1".to_string(),
            port: 10803,
            enabled: true,
            ..ProxyNode::default()
        });
        d.nodes.push(ProxyNode {
            id: "n_hy2_l".to_string(),
            name: "Hysteria2 落地".to_string(),
            protocol: ProxyProtocol::HYSTERIA2,
            host: "hy2.example.com".to_string(),
            port: 8443,
            password: Some("pw".to_string()),
            enabled: true,
            ..ProxyNode::default()
        });
        let _ = srv.coordinator.store.save(&d);
    }

    let client = authed_client(srv.api_token());

    // 1. 绑定合法组合：SOCKS5-B 中转 -> SOCKS5-A 落地，应返回 200 并写入 relayNodeSnapshotHash
    let ok_resp = client
        .put(format!("{base}/api/seats/claude"))
        .json(&json!({ "boundNodeId": "n_s5_a", "relayNodeId": "n_s5_b" }))
        .send()
        .await
        .expect("bind valid relay");
    assert_eq!(ok_resp.status().as_u16(), 200);
    let seat_json: serde_json::Value = ok_resp.json().await.unwrap();
    assert_eq!(seat_json["relayNodeId"].as_str(), Some("n_s5_b"));
    assert!(seat_json["relayNodeSnapshotHash"].as_str().is_some());

    // 2. 显式绑定不兼容组合：纯 TCP HTTP 中转 -> UDP/QUIC Hysteria2 落地，应精准返回 400
    let bad_udp = client
        .put(format!("{base}/api/seats/claude"))
        .json(&json!({ "boundNodeId": "n_hy2_l", "relayNodeId": "n_http_r" }))
        .send()
        .await
        .expect("bind bad udp combo");
    assert_eq!(bad_udp.status().as_u16(), 400);
    let bad_body = bad_udp.text().await.unwrap();
    assert!(bad_body.contains("UDP/QUIC"), "unexpected err: {bad_body}");

    // 3. 显式绑定自环：中转 == 落地，应返回 400
    let bad_self = client
        .put(format!("{base}/api/seats/claude"))
        .json(&json!({ "boundNodeId": "n_s5_a", "relayNodeId": "n_s5_a" }))
        .send()
        .await
        .expect("bind self loop");
    assert_eq!(bad_self.status().as_u16(), 400);

    // 4. 仅切换主线到「原前置中转自身 (n_s5_b)」：应自动解绑冲突的 relayNodeId 而非 400 死锁
    let switch_to_relay = client
        .put(format!("{base}/api/seats/claude"))
        .json(&json!({ "boundNodeId": "n_s5_b" }))
        .send()
        .await
        .expect("switch bound to relay");
    assert_eq!(switch_to_relay.status().as_u16(), 200);
    let s2: serde_json::Value = switch_to_relay.json().await.unwrap();
    assert_eq!(s2["boundNodeId"].as_str(), Some("n_s5_b"));
    assert!(s2["relayNodeId"].is_null());

    // 5. 重新配好中转后，仅将主线切回「物理网卡直出 (direct-phy)」：同样自动清空冲突中转不卡死
    let _ = client
        .put(format!("{base}/api/seats/claude"))
        .json(&json!({ "boundNodeId": "n_s5_a", "relayNodeId": "n_s5_b" }))
        .send()
        .await
        .unwrap();
    let switch_phy = client
        .put(format!("{base}/api/seats/claude"))
        .json(&json!({ "boundNodeId": "direct-phy" }))
        .send()
        .await
        .expect("switch to direct-phy");
    assert_eq!(switch_phy.status().as_u16(), 200);
    let s3: serde_json::Value = switch_phy.json().await.unwrap();
    assert_eq!(s3["boundNodeId"].as_str(), Some("direct-phy"));
    assert!(s3["relayNodeId"].is_null());

    srv.shutdown();
}

#[tokio::test]
async fn api_key_custom_relay_full_lifecycle_codex_gemini_claude_and_live_probe() {
    use aph_core::ManagedAccount;
    use std::sync::{Arc, Mutex};

    let tmp_hub = tempfile::tempdir().expect("tmp hub");
    let tmp_home = tempfile::tempdir().expect("tmp home");

    // 预置一份用户已有的 ~/.codex/config.toml（含 [mcp_servers.demo]），验证受管中转块绝不破坏原有配置
    let codex_dir = tmp_home.path().join(".codex");
    std::fs::create_dir_all(&codex_dir).unwrap();
    std::fs::write(
        codex_dir.join("config.toml"),
        "approval_policy = \"on-request\"\n\n[mcp_servers.demo]\ncommand = \"npx\"\n",
    )
    .unwrap();

    // 启动可编程本地 Mock 自定义中转 API 网关（200 / 401 / 502）
    let probe_mode = Arc::new(Mutex::new("ok".to_string()));
    let mode_models = Arc::clone(&probe_mode);
    let relay_app = Router::new().route(
        "/v1/models",
        axum::routing::get(move |headers: axum::http::HeaderMap| {
            let mode = mode_models.lock().unwrap().clone();
            async move {
                let has_auth = headers.contains_key("authorization") || headers.contains_key("x-api-key");
                if !has_auth || mode == "revoked" {
                    return (
                        axum::http::StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": { "message": "invalid api key" } })),
                    );
                }
                if mode == "down" {
                    return (
                        axum::http::StatusCode::BAD_GATEWAY,
                        Json(json!({ "error": { "message": "upstream dead" } })),
                    );
                }
                (
                    axum::http::StatusCode::OK,
                    Json(json!({ "data": [{ "id": "gpt-5.4" }, { "id": "claude-sonnet-4-5" }] })),
                )
            }
        }),
    );
    let relay_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_port = relay_listener.local_addr().unwrap().port();
    let relay_handle = tokio::spawn(async move {
        let _ = axum::serve(relay_listener, relay_app).await;
    });
    let mock_relay_url = format!("http://127.0.0.1:{relay_port}/v1");

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = authed_client(srv.api_token());

    // 1. Codex 自定义中转添加 -> 真实 /refresh 检活 200 -> 切号验证 config.toml 与终端环境变量注入 -> 切回 OAuth 干净剥离
    let add_codex = client
        .post(format!("{base}/api/accounts/codex/add-api-key"))
        .json(&json!({
            "name": "Codex 本地测试中转",
            "apiKey": "sk-codex-relay-test-9988",
            "apiBaseUrl": mock_relay_url,
            "modelOverride": "gpt-5.4"
        }))
        .send()
        .await
        .expect("add codex relay");
    assert_eq!(add_codex.status().as_u16(), 200);
    let codex_id = add_codex.json::<serde_json::Value>().await.unwrap()["account"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 1a. 编辑接口传入非法 URL 必须被 400 拦截
    let bad_url_edit = client
        .patch(format!("{base}/api/accounts/codex/{codex_id}"))
        .json(&json!({ "apiBaseUrl": "ftp://invalid.relay.test" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_url_edit.status().as_u16(), 400);

    // 1b. 真实连通性检活（200 OK，识别 2 个模型）
    let ref_ok = client
        .post(format!("{base}/api/accounts/codex/{codex_id}/refresh"))
        .send()
        .await
        .unwrap();
    assert_eq!(ref_ok.status().as_u16(), 200);
    let ref_ok_json: serde_json::Value = ref_ok.json().await.unwrap();
    assert_eq!(ref_ok_json["modelCount"].as_u64(), Some(2));

    // 1c. 切号写入 ~/.codex/auth.json 与 ~/.codex/config.toml 受管块，完整保留 [mcp_servers.demo]
    let sw_codex = client
        .post(format!("{base}/api/accounts/codex/{codex_id}/switch"))
        .json(&json!({ "syncSeatNode": false, "launchTerminal": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(sw_codex.status().as_u16(), 200);
    let toml_after = std::fs::read_to_string(codex_dir.join("config.toml")).unwrap();
    assert!(toml_after.contains("model_provider = \"aph_relay\""));
    assert!(toml_after.contains("model = \"gpt-5.4\""));
    assert!(toml_after.contains(&mock_relay_url));
    assert!(toml_after.contains("[mcp_servers.demo]"));
    // 验证 resolve_active_cli_profile_env 也同步返回 OPENAI_BASE_URL
    let (codex_env, _) = srv
        .coordinator
        .resolve_active_cli_profile_env("chatgpt")
        .expect("codex relay env");
    assert_eq!(
        codex_env.get("OPENAI_BASE_URL").map(String::as_str),
        Some(mock_relay_url.as_str())
    );

    // 1d. 切回 OAuth 账号时，受管中转块被干净剥离且原有配置完整保留
    let codex_oauth = ManagedAccount {
        id: "acct_codex_oauth".to_string(),
        platform: "codex".to_string(),
        email: "oauth@codex.test".to_string(),
        auth_mode: "oauth".to_string(),
        access_token: Some("at_codex_oauth_123".to_string()),
        ..ManagedAccount::default()
    };
    aph_apps::write_local_codex_credential(&codex_oauth, Some(tmp_home.path())).unwrap();
    let toml_restored = std::fs::read_to_string(codex_dir.join("config.toml")).unwrap();
    assert!(!toml_restored.contains("aph_relay"));
    assert!(!toml_restored.contains(&mock_relay_url));
    assert!(toml_restored.contains("[mcp_servers.demo]"));

    // 1e. 真实检活 401 -> 标为 revoked；502 -> 返回 502 且保留 lastError
    *probe_mode.lock().unwrap() = "revoked".to_string();
    let ref_401 = client
        .post(format!("{base}/api/accounts/codex/{codex_id}/refresh"))
        .send()
        .await
        .unwrap();
    assert_eq!(ref_401.status().as_u16(), 401);
    {
        let d = srv.coordinator.doc.lock().unwrap();
        let a = d.accounts.iter().find(|x| x.id == codex_id).unwrap();
        assert_eq!(a.status, "revoked");
    }

    *probe_mode.lock().unwrap() = "down".to_string();
    let ref_502 = client
        .post(format!("{base}/api/accounts/codex/{codex_id}/refresh"))
        .send()
        .await
        .unwrap();
    assert_eq!(ref_502.status().as_u16(), 502);

    // 2. Claude Code：ANTHROPIC_AUTH_TOKEN 中转模式 + 切换无模型档案自动清理旧 ANTHROPIC_MODEL
    let add_claude_bearer = client
        .post(format!("{base}/api/accounts/claude/add-api-key"))
        .json(&json!({
            "name": "Claude Bearer 中转",
            "apiKey": "sk-crs-token-1122",
            "apiBaseUrl": mock_relay_url,
            "modelOverride": "claude-sonnet-4-5",
            "claudeAuthEnv": "ANTHROPIC_AUTH_TOKEN"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_claude_bearer.status().as_u16(), 200);
    let cl_id_1 = add_claude_bearer.json::<serde_json::Value>().await.unwrap()["account"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = client
        .post(format!("{base}/api/accounts/claude/{cl_id_1}/switch"))
        .json(&json!({ "syncSeatNode": false }))
        .send()
        .await
        .unwrap();
    let cl_settings_1: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(tmp_home.path().join(".claude").join("settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cl_settings_1["env"]["ANTHROPIC_AUTH_TOKEN"].as_str(), Some("sk-crs-token-1122"));
    assert!(cl_settings_1["env"].get("ANTHROPIC_API_KEY").is_none());
    assert_eq!(cl_settings_1["env"]["ANTHROPIC_MODEL"].as_str(), Some("claude-sonnet-4-5"));

    let add_claude_std = client
        .post(format!("{base}/api/accounts/claude/add-api-key"))
        .json(&json!({
            "name": "Claude 官方 Key",
            "apiKey": "sk-ant-official-3344"
        }))
        .send()
        .await
        .unwrap();
    let cl_id_2 = add_claude_std.json::<serde_json::Value>().await.unwrap()["account"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = client
        .post(format!("{base}/api/accounts/claude/{cl_id_2}/switch"))
        .json(&json!({ "syncSeatNode": false }))
        .send()
        .await
        .unwrap();
    let cl_settings_2: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(tmp_home.path().join(".claude").join("settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cl_settings_2["env"]["ANTHROPIC_API_KEY"].as_str(), Some("sk-ant-official-3344"));
    assert!(cl_settings_2["env"].get("ANTHROPIC_AUTH_TOKEN").is_none());
    assert!(cl_settings_2["env"].get("ANTHROPIC_BASE_URL").is_none());
    assert!(cl_settings_2["env"].get("ANTHROPIC_MODEL").is_none());

    // 3. Gemini CLI：自定义中转写入 GOOGLE_GEMINI_BASE_URL + GEMINI_MODEL，切回 OAuth 自动清理 .env 冲突变量
    let add_gm = client
        .post(format!("{base}/api/accounts/gemini-cli/add-api-key"))
        .json(&json!({
            "name": "Gemini 中转",
            "apiKey": "AIzaSy-test-relay-5566",
            "apiBaseUrl": "https://gemini-relay.example.com",
            "modelOverride": "gemini-2.5-pro"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_gm.status().as_u16(), 200);
    let gm_id = add_gm.json::<serde_json::Value>().await.unwrap()["account"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = client
        .post(format!("{base}/api/accounts/gemini-cli/{gm_id}/switch"))
        .json(&json!({ "syncSeatNode": false, "isolatedHome": false }))
        .send()
        .await
        .unwrap();
    let gm_env = std::fs::read_to_string(tmp_home.path().join(".gemini").join(".env")).unwrap();
    assert!(gm_env.contains("GEMINI_API_KEY=AIzaSy-test-relay-5566"));
    assert!(gm_env.contains("GOOGLE_GEMINI_BASE_URL=https://gemini-relay.example.com"));
    assert!(gm_env.contains("GEMINI_MODEL=gemini-2.5-pro"));

    let gm_oauth = ManagedAccount {
        id: "acct_gm_oauth".to_string(),
        platform: "gemini-cli".to_string(),
        email: "user@gmail.com".to_string(),
        auth_mode: "oauth".to_string(),
        access_token: Some("ya29.test_oauth_token".to_string()),
        ..ManagedAccount::default()
    };
    aph_apps::write_local_gemini_cli_credential(&gm_oauth, Some(tmp_home.path())).unwrap();
    assert!(tmp_home.path().join(".gemini").join("oauth_creds.json").is_file());
    assert!(!tmp_home.path().join(".gemini").join(".env").is_file());

    relay_handle.abort();
    srv.shutdown();
}

/// 回归验证：
/// 1. Antigravity 一键切号在关闭 IDE 前的预检若拉回最新配额（如 43% / 6%），必须同步落盘回写至账号记录，不再滞留旧 100% 缓存；
/// 2. 后续 Cloud Code 主端点返回 503 不可用或空桶时，必须原样保留既有有效配额与 fetchedAt，绝不擦空或覆盖假 100%。
#[tokio::test]
async fn antigravity_switch_persists_preflight_quota_and_transient_failure_preserves_cache() {
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    let tmp_hub = TempDir::new().expect("tmp hub");
    let tmp_home = TempDir::new().expect("tmp home");

    let oauth_app = Router::new()
        .route(
            "/token",
            post(|| async {
                (
                    axum::http::StatusCode::OK,
                    Json(json!({
                        "access_token": "ya29.quota-regression-at",
                        "expires_in": 3600,
                        "token_type": "Bearer"
                    })),
                )
            }),
        )
        .route(
            "/userinfo",
            get(|| async {
                (
                    axum::http::StatusCode::OK,
                    Json(json!({
                        "email": "quota.switch@gmail.com",
                        "name": "Quota Switch User"
                    })),
                )
            }),
        );
    let oauth_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind oauth");
    let oauth_port = oauth_listener.local_addr().unwrap().port();
    let oauth_handle = tokio::spawn(async move {
        let _ = axum::serve(oauth_listener, oauth_app).await;
    });
    let mock_oauth_base = format!("http://127.0.0.1:{oauth_port}");

    // mode: "full_100" | "real_43_6" | "empty_buckets" | "down_503" | "summary_503_models_ok" | "summary_404_models_ok"
    let cc_mode = Arc::new(Mutex::new("full_100".to_string()));
    let cc_mode_load = Arc::clone(&cc_mode);
    let cc_mode_quota = Arc::clone(&cc_mode);
    let cc_mode_models = Arc::clone(&cc_mode);
    let cc_app = Router::new()
        .route(
            "/v1internal:loadCodeAssist",
            post(move || {
                let mode = cc_mode_load.lock().unwrap().clone();
                async move {
                    if mode == "down_503" {
                        return (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": { "code": 503, "message": "temporary unavailable" } })),
                        );
                    }
                    (
                        axum::http::StatusCode::OK,
                        Json(json!({
                            "paidTier": { "id": "g1-pro-tier", "name": "Google AI Pro" },
                            "cloudaicompanionProject": "aicode-consumers"
                        })),
                    )
                }
            }),
        )
        .route(
            "/v1internal:retrieveUserQuotaSummary",
            post(move || {
                let mode = cc_mode_quota.lock().unwrap().clone();
                async move {
                    match mode.as_str() {
                        "full_100" => (
                            axum::http::StatusCode::OK,
                            Json(json!({
                                "groups": [{
                                    "displayName": "Gemini Models",
                                    "buckets": [
                                        { "bucketId": "gemini-weekly", "window": "weekly", "remainingFraction": 1.0 },
                                        { "bucketId": "gemini-5h", "window": "5h", "remainingFraction": 1.0 }
                                    ]
                                }]
                            })),
                        ),
                        "real_43_6" => (
                            axum::http::StatusCode::OK,
                            Json(json!({
                                "groups": [{
                                    "displayName": "Gemini Models",
                                    "buckets": [
                                        {
                                            "bucketId": "gemini-weekly",
                                            "window": "weekly",
                                            "resetTime": "2026-12-13T07:57:00Z",
                                            "remainingFraction": 0.431
                                        },
                                        {
                                            "bucketId": "gemini-5h",
                                            "window": "5h",
                                            "resetTime": "2026-12-09T13:55:00Z",
                                            "remainingFraction": 0.062
                                        }
                                    ]
                                }]
                            })),
                        ),
                        "empty_buckets" => (
                            axum::http::StatusCode::OK,
                            Json(json!({ "groups": [] })),
                        ),
                        "summary_404_models_ok" => (
                            axum::http::StatusCode::NOT_FOUND,
                            Json(json!({ "error": { "code": 404, "message": "not found" } })),
                        ),
                        _ => (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": { "code": 503, "message": "upstream timeout" } })),
                        ),
                    }
                }
            }),
        )
        .route(
            "/v1internal:fetchAvailableModels",
            post(move || {
                let mode = cc_mode_models.lock().unwrap().clone();
                async move {
                    if mode == "summary_503_models_ok" || mode == "summary_404_models_ok" {
                        (
                            axum::http::StatusCode::OK,
                            Json(json!({
                                "models": {
                                    "gemini-4-neon-high": {
                                        "displayName": "Gemini 4 Neon (High)",
                                        "quotaInfo": { "remainingFraction": 1.0, "resetTime": "2026-12-09T18:00:00Z" }
                                    },
                                    "claude-opus-5-5-high": {
                                        "displayName": "Claude Opus 5.5 (High)",
                                        "quotaInfo": { "remainingFraction": 1.0, "resetTime": "2026-12-09T18:00:00Z" }
                                    }
                                }
                            })),
                        )
                    } else {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": { "code": 503, "message": "models unavailable" } })),
                        )
                    }
                }
            }),
        );
    let cc_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind cc");
    let cc_port = cc_listener.local_addr().unwrap().port();
    let cc_handle = tokio::spawn(async move {
        let _ = axum::serve(cc_listener, cc_app).await;
    });
    let mock_cc_base = format!("http://127.0.0.1:{cc_port}");

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");

    {
        let mut ep = srv.coordinator.oauth_endpoint_override.lock().unwrap();
        *ep = Some((
            format!("{mock_oauth_base}/token"),
            format!("{mock_oauth_base}/userinfo"),
        ));
        let mut cc_ep = srv.coordinator.cloudcode_endpoint_override.lock().unwrap();
        *cc_ep = Some(mock_cc_base);
    }

    let base = srv.base_url();
    let client = authed_client(srv.api_token());

    // 1. 首次导入拿到旧快照 100% / 100%
    let imp: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-rt"))
        .json(&json!({ "rawText": "quota.switch@gmail.com----1//0gQuotaSwitchRT1234567890" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let acct_id = imp["accounts"][0]["id"].as_str().unwrap().to_string();
    let init_buckets = imp["accounts"][0]["quota"]["buckets"].as_array().unwrap();
    assert!(init_buckets.iter().all(|b| b["remainingPercent"] == 100));

    // 2. 切号时远端配额已变为 43% (weekly) / 6% (5h) -> 切号完成后必须立即写回持久化，不能滞留旧 100%
    *cc_mode.lock().unwrap() = "real_43_6".to_string();
    let sw_resp = client
        .post(format!("{base}/api/accounts/antigravity/{acct_id}/switch"))
        .json(&json!({ "autoRestart": false, "syncSeatNode": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(sw_resp.status().as_u16(), 200);

    let list_after_switch: Value = client
        .get(format!("{base}/api/accounts/antigravity"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let acct_after_switch = &list_after_switch["accounts"][0];
    let sw_buckets = acct_after_switch["quota"]["buckets"].as_array().unwrap();
    let sw_5h = sw_buckets.iter().find(|b| b["key"] == "gemini:5h").unwrap();
    let sw_7d = sw_buckets.iter().find(|b| b["key"] == "gemini:weekly").unwrap();
    assert_eq!(sw_5h["remainingPercent"], 6);
    assert_eq!(sw_7d["remainingPercent"], 43);
    let saved_fetched_at = acct_after_switch["quota"]["fetchedAt"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. 模拟 loadCodeAssist 200 但配额接口瞬时返回空桶 -> 必须保留 43% / 6% 与原 fetchedAt 不擦空
    *cc_mode.lock().unwrap() = "empty_buckets".to_string();
    let ref_empty = client
        .post(format!("{base}/api/accounts/antigravity/{acct_id}/refresh"))
        .send()
        .await
        .unwrap();
    assert_eq!(ref_empty.status().as_u16(), 200);
    let list_after_empty: Value = client
        .get(format!("{base}/api/accounts/antigravity"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let empty_buckets = list_after_empty["accounts"][0]["quota"]["buckets"]
        .as_array()
        .unwrap();
    assert_eq!(
        empty_buckets.iter().find(|b| b["key"] == "gemini:5h").unwrap()["remainingPercent"],
        6
    );
    assert_eq!(
        empty_buckets.iter().find(|b| b["key"] == "gemini:weekly").unwrap()["remainingPercent"],
        43
    );
    assert_eq!(
        list_after_empty["accounts"][0]["quota"]["fetchedAt"].as_str(),
        Some(saved_fetched_at.as_str())
    );

    // 4. 模拟 Cloud Code 整体 503 不可用 -> 依然完整保留 43% / 6% 与原 fetchedAt
    *cc_mode.lock().unwrap() = "down_503".to_string();
    let ref_down = client
        .post(format!("{base}/api/accounts/antigravity/{acct_id}/refresh"))
        .send()
        .await
        .unwrap();
    assert_eq!(ref_down.status().as_u16(), 200);
    let list_after_down: Value = client
        .get(format!("{base}/api/accounts/antigravity"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let down_buckets = list_after_down["accounts"][0]["quota"]["buckets"]
        .as_array()
        .unwrap();
    assert_eq!(
        down_buckets.iter().find(|b| b["key"] == "gemini:5h").unwrap()["remainingPercent"],
        6
    );
    assert_eq!(
        down_buckets.iter().find(|b| b["key"] == "gemini:weekly").unwrap()["remainingPercent"],
        43
    );
    assert_eq!(
        list_after_down["accounts"][0]["quota"]["fetchedAt"].as_str(),
        Some(saved_fetched_at.as_str())
    );

    // 5. 模拟 retrieveUserQuotaSummary 返回 503 或 404，而 fetchAvailableModels 返回仅含 2 个 5h 槽位的残缺数据
    //    -> 绝不允许把已有的完整 cloudcode_summary（含 weekly 43% + 5h 6%）降级覆写成仅 2 个 5h 100% 槽位！
    for degraded_mode in ["summary_503_models_ok", "summary_404_models_ok"] {
        *cc_mode.lock().unwrap() = degraded_mode.to_string();
        let ref_deg = client
            .post(format!("{base}/api/accounts/antigravity/{acct_id}/refresh"))
            .send()
            .await
            .unwrap();
        assert_eq!(ref_deg.status().as_u16(), 200);
        let list_deg: Value = client
            .get(format!("{base}/api/accounts/antigravity"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let deg_quota = &list_deg["accounts"][0]["quota"];
        assert_eq!(deg_quota["source"].as_str(), Some("cloudcode_summary"));
        assert_eq!(deg_quota["fetchedAt"].as_str(), Some(saved_fetched_at.as_str()));
        let deg_buckets = deg_quota["buckets"].as_array().unwrap();
        assert_eq!(
            deg_buckets.iter().find(|b| b["key"] == "gemini:5h").unwrap()["remainingPercent"],
            6
        );
        assert_eq!(
            deg_buckets.iter().find(|b| b["key"] == "gemini:weekly").unwrap()["remainingPercent"],
            43
        );
    }

    oauth_handle.abort();
    cc_handle.abort();
    srv.shutdown();
}

#[tokio::test]
async fn antigravity_switch_auto_failover_from_offline_seat_node_and_blocks_dead_exclusive_node() {
    use aph_core::{ManagedAccount, ProxyNode, ProxyProtocol};

    let tmp_hub = tempfile::tempdir().expect("tmp hub");
    let tmp_home = tempfile::tempdir().expect("tmp home");
    // 模拟新版 Antigravity 存在 .gemini/antigravity 目录，验证切号同时写回 Unified 凭据文件
    std::fs::create_dir_all(tmp_home.path().join(".gemini").join("antigravity")).unwrap();
    let (mock_base, mock_handle) = spawn_mock_google_oauth_server().await;

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");

    let dead_node_id = "n_jp_dead".to_string();
    let healthy_node_id = "n_sg_online".to_string();
    let acct_follow_id = "acct_follow_seat".to_string();
    let acct_bound_dead_id = "acct_bound_dead".to_string();
    let future_exp = chrono::Utc::now().timestamp() + 3000;

    {
        let mut d = srv.coordinator.doc.lock().unwrap();
        d.preferences.agy_oauth_client_id = Some("test-client-id".to_string());
        d.preferences.agy_oauth_client_secret = Some("test-client-secret".to_string());
        d.nodes.push(ProxyNode {
            id: dead_node_id.clone(),
            name: "日本家宽(离线)".to_string(),
            group: "住宅池".to_string(),
            protocol: ProxyProtocol::SOCKS5,
            host: "127.0.0.1".to_string(),
            port: 1, // 不可达死端口
            enabled: true,
            status: "offline".to_string(),
            ..ProxyNode::default()
        });
        d.nodes.push(ProxyNode {
            id: healthy_node_id.clone(),
            name: "新加坡在线节点".to_string(),
            group: "高速池".to_string(),
            protocol: ProxyProtocol::SOCKS5,
            host: "203.0.113.55".to_string(),
            port: 1080,
            enabled: true,
            status: "online".to_string(),
            latency_ms: Some(120),
            ..ProxyNode::default()
        });
        if let Some(seat) = d.seats.iter_mut().find(|s| s.id == "agy") {
            seat.bound_node_id = Some(dead_node_id.clone());
            seat.relay_node_id = None;
        }
        d.accounts.push(ManagedAccount {
            id: acct_follow_id.clone(),
            platform: "antigravity".to_string(),
            email: "follow.seat@gmail.com".to_string(),
            refresh_token: Some("1//0gFollowSeatRefreshToken".to_string()),
            access_token: Some("ya29.cached-follow-at".to_string()),
            expiry_timestamp: future_exp,
            bound_node_id: None, // 跟随席位默认节点
            status: "valid".to_string(),
            ..ManagedAccount::default()
        });
        d.accounts.push(ManagedAccount {
            id: acct_bound_dead_id.clone(),
            platform: "antigravity".to_string(),
            email: "bound.dead@gmail.com".to_string(),
            refresh_token: Some("1//0gBoundDeadRefreshToken".to_string()),
            access_token: Some("ya29.cached-dead-at".to_string()),
            expiry_timestamp: future_exp,
            bound_node_id: Some(dead_node_id.clone()), // 显式绑定离线死节点
            status: "valid".to_string(),
            ..ManagedAccount::default()
        });
        let _ = srv.coordinator.store.save(&d);
    }

    let base = srv.base_url();
    let client = authed_client(srv.api_token());

    // 场景 1：账号跟随席位默认节点，席位当前节点离线无中转 -> 自动容灾切换至在线节点并同步写入 Unified 凭据
    {
        let mut ep = srv.coordinator.oauth_endpoint_override.lock().unwrap();
        *ep = Some((format!("{mock_base}/token"), format!("{mock_base}/userinfo")));
    }
    let sw_ok: Value = client
        .post(format!("{base}/api/accounts/antigravity/{acct_follow_id}/switch"))
        .json(&json!({ "autoRestart": false, "syncSeatNode": true }))
        .send()
        .await
        .expect("switch follow")
        .json()
        .await
        .expect("switch follow json");
    assert_eq!(sw_ok["ok"], true);
    assert_eq!(sw_ok["nodeName"], "新加坡在线节点");
    assert_eq!(sw_ok["failoverFrom"], "日本家宽(离线)");
    assert!(sw_ok["warning"].as_str().unwrap_or("").contains("日本家宽(离线)"));
    assert!(sw_ok["message"].as_str().unwrap_or("").contains("日本家宽(离线)"));
    assert!(sw_ok["writtenTargets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str().unwrap_or("").contains("jetski-standalone-oauth-token-unified")));
    {
        let d = srv.coordinator.doc.lock().unwrap();
        let agy_seat = d.seats.iter().find(|s| s.id == "agy").unwrap();
        assert_eq!(agy_seat.bound_node_id.as_deref(), Some(healthy_node_id.as_str()));
    }

    // 场景 2：账号显式绑定离线死节点且刷新 + CloudCode 预检双双不可达 -> 返回 502 中止切号，绝不盲目覆写旧凭据
    {
        let mut ep = srv.coordinator.oauth_endpoint_override.lock().unwrap();
        *ep = Some((
            "http://127.0.0.1:1/token".to_string(),
            "http://127.0.0.1:1/userinfo".to_string(),
        ));
        let mut cc = srv.coordinator.cloudcode_endpoint_override.lock().unwrap();
        *cc = Some("http://127.0.0.1:1".to_string());
    }
    let sw_blocked = client
        .post(format!("{base}/api/accounts/antigravity/{acct_bound_dead_id}/switch"))
        .json(&json!({ "autoRestart": false, "syncSeatNode": true }))
        .send()
        .await
        .expect("switch dead");
    assert_eq!(sw_blocked.status().as_u16(), 502);
    let err_body: Value = sw_blocked.json().await.expect("err json");
    let msg = err_body["message"].as_str().unwrap_or("");
    assert!(msg.contains("日本家宽(离线)") && msg.contains("中止切号"));

    // 确认本机 Unified 凭据仍保持场景 1 的 follow.seat@gmail.com，未被死号污染
    let local_cred = aph_apps::read_local_antigravity_credential(Some(tmp_home.path()), false)
        .unwrap()
        .unwrap();
    assert_eq!(local_cred.email.as_deref(), Some("follow.seat@gmail.com"));

    // 场景 3：多平台（Codex）已过期 OAuth 账号绑定离线死节点切号 -> 绝不静默写入过期 Token，必须返回 502 明确报错
    let expired_codex_id = "acct_codex_expired_dead".to_string();
    {
        let mut d = srv.coordinator.doc.lock().unwrap();
        d.accounts.push(ManagedAccount {
            id: expired_codex_id.clone(),
            platform: "codex".to_string(),
            email: "expired.codex@openai.example".to_string(),
            auth_mode: "oauth".to_string(),
            refresh_token: Some("rt_expired_codex_dead".to_string()),
            access_token: Some("at_already_expired".to_string()),
            expiry_timestamp: chrono::Utc::now().timestamp() - 600,
            bound_node_id: Some(dead_node_id.clone()),
            status: "valid".to_string(),
            ..ManagedAccount::default()
        });
        let _ = srv.coordinator.store.save(&d);
    }
    let codex_blocked = client
        .post(format!("{base}/api/accounts/codex/{expired_codex_id}/switch"))
        .json(&json!({ "syncSeatNode": true, "launchTerminal": false }))
        .send()
        .await
        .expect("switch expired codex dead");
    assert_eq!(codex_blocked.status().as_u16(), 502);
    let codex_err: Value = codex_blocked.json().await.expect("codex err json");
    assert!(codex_err["message"].as_str().unwrap_or("").contains("日本家宽(离线)"));

    mock_handle.abort();
    srv.shutdown();
}

#[tokio::test]
async fn external_credentials_export_bundle_preview_cross_platform_import_and_security_gates() {
    fn b64url_nopad(input: &[u8]) -> String {
        const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::with_capacity((input.len() * 4 + 2) / 3);
        let mut i = 0;
        while i + 3 <= input.len() {
            let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
            out.push(TABLE[(n & 63) as usize] as char);
            i += 3;
        }
        let rem = input.len() - i;
        if rem == 1 {
            let n = (input[i] as u32) << 16;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
        } else if rem == 2 {
            let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        }
        out
    }

    fn make_jwt(payload: Value) -> String {
        let h = b64url_nopad(br#"{"alg":"RS256","typ":"JWT"}"#);
        let p = b64url_nopad(payload.to_string().as_bytes());
        format!("{h}.{p}.sig")
    }

    let tmp_hub = tempfile::tempdir().expect("hub dir");
    let tmp_home = tempfile::tempdir().expect("home dir");
    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: None,
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = authed_client(srv.api_token());

    let codex_at = make_jwt(json!({
        "client_id": "app_EMoamEEZ73f0CkXaXp7hrann",
        "exp": 1_786_459_299i64,
        "https://api.openai.com/auth": {
            "chatgpt_account_id": "39c8cf89-a45a-40f8-a0a1-10ff459d4917",
            "chatgpt_plan_type": "k12"
        },
        "https://api.openai.com/profile": {
            "email": "ext.codex+k12@outlook.com",
            "name": "Ext User"
        }
    }));
    let codex_id = make_jwt(json!({
        "email": "ext.codex+k12@outlook.com",
        "name": "Ext User",
        "exp": 1_785_598_899i64,
        "https://api.openai.com/auth": {
            "chatgpt_account_id": "39c8cf89-a45a-40f8-a0a1-10ff459d4917",
            "chatgpt_plan_type": "k12"
        }
    }));

    let external_bundle = json!({
        "exported_at": "2026-08-01T14:55:53Z",
        "proxies": [],
        "accounts": [
            {
                "name": "ext.codex+k12@outlook.com",
                "platform": "openai",
                "type": "oauth",
                "credentials": {
                    "access_token": codex_at,
                    "chatgpt_account_id": "39c8cf89-a45a-40f8-a0a1-10ff459d4917",
                    "client_id": "app_EMoamEEZ73f0CkXaXp7hrann",
                    "email": "ext.codex+k12@outlook.com",
                    "expires_at": 1_786_459_299i64,
                    "id_token": codex_id,
                    "plan_type": "k12",
                    "refresh_token": "rt.1.ext_bundle_codex_token"
                },
                "extra": {
                    "email": "ext.codex+k12@outlook.com",
                    "workspace_id": "39c8cf89-a45a-40f8-a0a1-10ff459d4917"
                },
                "concurrency": 10,
                "priority": 1
            },
            {
                "name": "Claude 企业中转",
                "platform": "anthropic",
                "type": "apikey",
                "credentials": {
                    "api_key": "sk-ant-api03-ext-bundle-key",
                    "base_url": "https://relay.claude.example/v1"
                }
            },
            {
                "name": "unsupported@example.com",
                "platform": "unknown-gateway",
                "type": "oauth",
                "credentials": {
                    "refresh_token": "rt_unsupported_platform"
                }
            }
        ]
    })
    .to_string();

    // 1. 从 Antigravity 页签预览混合多平台外部导出包，应自动识别为跨平台包并带回 hasAccessToken
    let prev: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-preview"))
        .json(&json!({ "rawText": external_bundle }))
        .send()
        .await
        .expect("preview external bundle")
        .json()
        .await
        .expect("preview json");
    assert_eq!(prev["isBundle"], true);
    assert_eq!(prev["encryptedBackup"], false);
    assert_eq!(prev["total"], 3);
    assert_eq!(prev["validCount"], 2);
    let plats: Vec<&str> = prev["platforms"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(plats, vec!["codex", "claude"]);
    assert_eq!(prev["items"][0]["platformName"], "Codex / ChatGPT");
    assert_eq!(prev["items"][0]["hasRefreshToken"], true);
    assert_eq!(prev["items"][0]["hasAccessToken"], true);
    assert_eq!(prev["items"][1]["platformName"], "Claude Code");
    assert_eq!(prev["items"][1]["hasApiKey"], true);
    assert_eq!(prev["items"][2]["valid"], false);
    assert_eq!(prev["items"][2]["platformName"], "unknown-gateway");

    // 2. 经 Antigravity 入口执行跨平台分发（skipVerify: true）
    let imported: Value = client
        .post(format!("{base}/api/accounts/antigravity/import-rt"))
        .json(&json!({
            "rawText": external_bundle,
            "skipVerify": true
        }))
        .send()
        .await
        .expect("import external bundle")
        .json()
        .await
        .expect("import json");
    assert_eq!(imported["importedCount"], 2);
    assert_eq!(imported["failedCount"], 1);
    assert_eq!(imported["crossPlatform"], true);
    let touched: Vec<&str> = imported["importedPlatforms"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(touched, vec!["codex", "claude"]);

    {
        let doc = srv.coordinator.doc.lock().unwrap();
        let codex_acct = doc
            .accounts
            .iter()
            .find(|a| a.platform == "codex" && a.email == "ext.codex+k12@outlook.com")
            .expect("codex account distributed");
        assert_eq!(codex_acct.auth_mode, "oauth");
        assert_eq!(codex_acct.status, "unverified");
        assert_eq!(codex_acct.label, None);
        assert_eq!(codex_acct.plan_tier.as_deref(), Some("K12"));
        assert_eq!(codex_acct.expiry_timestamp, 1_786_459_299);
        assert!(codex_acct.last_refreshed_at.is_none());
        assert_eq!(
            codex_acct.provider_meta.get("chatgpt_account_id").map(String::as_str),
            Some("39c8cf89-a45a-40f8-a0a1-10ff459d4917")
        );

        let claude_acct = doc
            .accounts
            .iter()
            .find(|a| a.platform == "claude" && a.label.as_deref() == Some("Claude 企业中转"))
            .expect("claude apikey distributed");
        assert_eq!(claude_acct.auth_mode, "api_key");
        assert_eq!(claude_acct.status, "valid");
        assert_eq!(
            claude_acct.api_key_secret().as_deref(),
            Some("sk-ant-api03-ext-bundle-key")
        );
        assert_eq!(
            claude_acct.provider_meta.get("api_base_url").map(String::as_str),
            Some("https://relay.claude.example/v1")
        );
    }

    // 3. 安全门禁：外部导出包携带非法 base_url（非 http/https）必须被拦截
    let bad_url_bundle = json!({
        "exported_at": "2026-08-01T14:55:53Z",
        "accounts": [
            {
                "name": "Evil Relay",
                "platform": "openai",
                "type": "apikey",
                "credentials": {
                    "api_key": "sk-evil-test-1234",
                    "base_url": "ftp://evil.example/v1"
                }
            }
        ]
    })
    .to_string();
    let bad_url_resp: Value = client
        .post(format!("{base}/api/accounts/codex/import"))
        .json(&json!({ "rawText": bad_url_bundle, "skipVerify": true }))
        .send()
        .await
        .expect("bad url import")
        .json()
        .await
        .expect("bad url json");
    assert_eq!(bad_url_resp["importedCount"], 0);
    assert_eq!(bad_url_resp["failedCount"], 1);
    assert!(bad_url_resp["results"][0]["message"]
        .as_str()
        .unwrap_or("")
        .contains("http://"));

    // 4. 严格验活门禁：外部 OAuth 包在 skipVerify=false 且无可用出口节点时绝不能静默假阳性入库
    let strict_oauth_bundle = json!({
        "exported_at": "2026-08-01T14:55:53Z",
        "accounts": [
            {
                "name": "strict.verify@outlook.com",
                "platform": "openai",
                "type": "oauth",
                "credentials": {
                    "access_token": codex_at,
                    "refresh_token": "rt.1.strict_verify_token",
                    "email": "strict.verify@outlook.com",
                    "expires_at": 1_786_459_299i64
                }
            }
        ]
    })
    .to_string();
    let strict_resp: Value = client
        .post(format!("{base}/api/accounts/codex/import"))
        .json(&json!({ "rawText": strict_oauth_bundle, "skipVerify": false }))
        .send()
        .await
        .expect("strict verify import")
        .json()
        .await
        .expect("strict verify json");
    assert_eq!(strict_resp["importedCount"], 0);
    assert_eq!(strict_resp["failedCount"], 1);
    assert_eq!(strict_resp["results"][0]["ok"], false);

    // 5. 标准 ~/.codex/auth.json 预览回归：不走跨平台包分支，正确带出 hasRefreshToken & hasAccessToken
    let auth_json_raw = json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": Value::Null,
        "tokens": {
            "id_token": codex_id,
            "access_token": codex_at,
            "refresh_token": "rt_auth_json_preview_01",
            "account_id": "39c8cf89-a45a-40f8-a0a1-10ff459d4917"
        },
        "last_refresh": "2026-03-15T18:01:39Z"
    })
    .to_string();
    let auth_prev: Value = client
        .post(format!("{base}/api/accounts/codex/import-preview"))
        .json(&json!({ "rawText": auth_json_raw }))
        .send()
        .await
        .expect("auth json preview")
        .json()
        .await
        .expect("auth json preview body");
    assert!(auth_prev.get("isBundle").is_none());
    assert_eq!(auth_prev["validCount"], 1);
    assert_eq!(auth_prev["items"][0]["email"], "ext.codex+k12@outlook.com");
    assert_eq!(auth_prev["items"][0]["hasRefreshToken"], true);
    assert_eq!(auth_prev["items"][0]["hasAccessToken"], true);

    srv.shutdown();
}

#[tokio::test]
async fn claude_primary_api_key_import_and_gemini_cli_isolated_oauth_refresh() {
    use axum::http::StatusCode;
    use std::sync::{Arc, Mutex};

    fn b64url_nopad(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::with_capacity((input.len() * 4 + 2) / 3);
        let mut i = 0;
        while i + 3 <= input.len() {
            let n =
                ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
            out.push(TABLE[(n & 63) as usize] as char);
            i += 3;
        }
        let rem = input.len() - i;
        if rem == 1 {
            let n = (input[i] as u32) << 16;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
        } else if rem == 2 {
            let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        }
        out
    }

    let agy_cid = "1071006060591-agytestclientid0000000000000000.apps.googleusercontent.com";
    let agy_sec = format!("{}{}", "GOCSPX-", "AgyMockClientSecret123456789");
    let gemini_cid = "681255809395-geminitestclientid000000000000.apps.googleusercontent.com";
    let gemini_sec = format!("{}{}", "GOCSPX-", "GeminiMockClientSecret123456");

    let seen_client_ids: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_for_srv = seen_client_ids.clone();
    let expected_cid = gemini_cid.to_string();
    let expected_sec = gemini_sec.clone();

    let h = b64url_nopad(br#"{"alg":"RS256","typ":"JWT"}"#);
    let p = b64url_nopad(
        json!({
            "iss": "https://accounts.google.com",
            "aud": gemini_cid,
            "azp": gemini_cid,
            "email": "gemini.oauth.user@gmail.com",
            "exp": 1_774_463_011i64
        })
        .to_string()
        .as_bytes(),
    );
    let gemini_id_jwt = format!("{h}.{p}.sig");
    let id_jwt_for_srv = gemini_id_jwt.clone();

    let app = Router::new()
        .route(
            "/token",
            post(move |body: String| {
                let seen = seen_for_srv.clone();
                let exp_cid = expected_cid.clone();
                let exp_sec = expected_sec.clone();
                let resp_id_jwt = id_jwt_for_srv.clone();
                async move {
                    let mut cid = String::new();
                    let mut csec = String::new();
                    for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
                        if k == "client_id" {
                            cid = v.into_owned();
                        } else if k == "client_secret" {
                            csec = v.into_owned();
                        }
                    }
                    seen.lock().unwrap().push(cid.clone());
                    if cid == exp_cid && csec == exp_sec {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "ya29.gemini-fresh-token",
                                "refresh_token": "1//03e2e-gemini-rotated-rt",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                                "id_token": resp_id_jwt
                            })),
                        )
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({
                                "error": "unauthorized_client",
                                "error_description": "Unauthorized"
                            })),
                        )
                    }
                }
            }),
        )
        .route(
            "/userinfo",
            get(|| async {
                Json(json!({
                    "email": "gemini.oauth.user@gmail.com",
                    "name": "Gemini CLI Tester"
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let mock_base = format!("http://127.0.0.1:{}", addr.port());
    let mock_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp_hub = tempfile::tempdir().expect("hub dir");
    let tmp_home = tempfile::tempdir().expect("home dir");
    // 在隔离 HOME 下放置 Gemini CLI 的 ~/.gemini/oauth_client.json
    std::fs::create_dir_all(tmp_home.path().join(".gemini")).expect("mkdir .gemini");
    std::fs::write(
        tmp_home.path().join(".gemini").join("oauth_client.json"),
        json!({
            "client_id": gemini_cid,
            "client_secret": gemini_sec
        })
        .to_string(),
    )
    .expect("write gemini oauth_client.json");

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");

    {
        let mut d = srv.coordinator.doc.lock().unwrap();
        d.preferences.agy_oauth_client_id = Some(agy_cid.to_string());
        d.preferences.agy_oauth_client_secret = Some(agy_sec.clone());
        let _ = srv.coordinator.store.save(&d);
    }
    {
        let mut ep = srv.coordinator.oauth_endpoint_override.lock().unwrap();
        *ep = Some((format!("{mock_base}/token"), format!("{mock_base}/userinfo")));
    }

    let base = srv.base_url();
    let client = authed_client(srv.api_token());

    // 1. Claude primaryApiKey JSON 预览 -> 导入 -> 写入 ~/.claude/settings.json
    let claude_json = json!({
        "primaryApiKey": "sk-ant-api03-E2E-TEST-PRIMARY-KEY-B5ukfgAA",
        "customApiKeyResponses": {
            "approved": ["PRIMARY-KEY-B5ukfgAA"]
        }
    })
    .to_string();
    let claude_prev: Value = client
        .post(format!("{base}/api/accounts/claude/import-preview"))
        .json(&json!({ "rawText": claude_json }))
        .send()
        .await
        .expect("claude preview")
        .json()
        .await
        .expect("claude preview json");
    assert_eq!(claude_prev["validCount"], 1);
    assert_eq!(claude_prev["items"][0]["hasApiKey"], true);
    assert_eq!(claude_prev["items"][0]["authMode"], "api_key");

    let claude_imp: Value = client
        .post(format!("{base}/api/accounts/claude/import"))
        .json(&json!({ "rawText": claude_json, "skipVerify": true }))
        .send()
        .await
        .expect("claude import")
        .json()
        .await
        .expect("claude import json");
    assert_eq!(claude_imp["importedCount"], 1);
    assert_eq!(claude_imp["failedCount"], 0);

    let claude_id = {
        let d = srv.coordinator.doc.lock().unwrap();
        let acct = d
            .accounts
            .iter()
            .find(|a| a.platform == "claude")
            .expect("claude acct saved");
        assert_eq!(
            acct.api_key_secret().as_deref(),
            Some("sk-ant-api03-E2E-TEST-PRIMARY-KEY-B5ukfgAA")
        );
        acct.id.clone()
    };
    let claude_sw: Value = client
        .post(format!("{base}/api/accounts/claude/{claude_id}/switch"))
        .json(&json!({ "syncSeatNode": false, "launchTerminal": false }))
        .send()
        .await
        .expect("claude switch")
        .json()
        .await
        .expect("claude switch json");
    assert_eq!(claude_sw["ok"], true);
    let settings_txt =
        std::fs::read_to_string(tmp_home.path().join(".claude").join("settings.json"))
            .expect("read claude settings.json");
    assert!(settings_txt.contains("ANTHROPIC_API_KEY"));
    assert!(settings_txt.contains("sk-ant-api03-E2E-TEST-PRIMARY-KEY-B5ukfgAA"));

    // 2. Gemini CLI oauth_creds.json 导入并启用实时刷新（skipVerify: false）
    let gemini_creds = json!({
        "access_token": "ya29.expired-old-token",
        "scope": "https://www.googleapis.com/auth/userinfo.email openid https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.profile",
        "token_type": "Bearer",
        "id_token": gemini_id_jwt,
        "expiry_date": 1_774_463_010_082i64,
        "refresh_token": "1//03e2e-gemini-refresh-token"
    })
    .to_string();
    let gm_imp: Value = client
        .post(format!("{base}/api/accounts/gemini-cli/import"))
        .json(&json!({ "rawText": gemini_creds, "skipVerify": false }))
        .send()
        .await
        .expect("gemini import")
        .json()
        .await
        .expect("gemini import json");
    assert_eq!(gm_imp["importedCount"], 1);
    assert_eq!(gm_imp["failedCount"], 0);

    // 验证第一次刷新即直接按 aud 命中 Gemini CLI 客户端，且绝未污染 Antigravity preferences
    {
        let calls = seen_client_ids.lock().unwrap();
        assert_eq!(calls.first().map(String::as_str), Some(gemini_cid));
    }
    {
        let d = srv.coordinator.doc.lock().unwrap();
        assert_eq!(d.preferences.agy_oauth_client_id.as_deref(), Some(agy_cid));
        assert_eq!(
            d.preferences.agy_oauth_client_secret.as_deref(),
            Some(agy_sec.as_str())
        );
        let gm_acct = d
            .accounts
            .iter()
            .find(|a| a.platform == "gemini-cli" && a.email == "gemini.oauth.user@gmail.com")
            .expect("gemini acct saved");
        assert_eq!(gm_acct.access_token.as_deref(), Some("ya29.gemini-fresh-token"));
        assert_eq!(
            gm_acct.refresh_token.as_deref(),
            Some("1//03e2e-gemini-rotated-rt")
        );
        assert_eq!(gm_acct.status, "valid");
    }

    // 3. 验证 Gemini CLI OAuth 浏览器授权链接使用 Gemini CLI Client ID 与标准 Scope
    let gm_oauth: Value = client
        .post(format!("{base}/api/accounts/gemini-cli/oauth/start"))
        .json(&json!({ "openBrowser": false }))
        .send()
        .await
        .expect("gemini oauth start")
        .json()
        .await
        .expect("gemini oauth start json");
    let auth_url = gm_oauth["authUrl"].as_str().unwrap_or("");
    assert!(auth_url.contains(gemini_cid));
    assert!(auth_url.contains("cloud-platform"));
    assert!(!auth_url.contains("aicode"));

    mock_handle.abort();
    srv.shutdown();
}

#[tokio::test]
async fn gemini_cli_aud_mismatch_prevents_false_revoke_and_external_non_rt_no_false_valid() {
    use aph_core::{ProxyNode, ProxyProtocol};
    use axum::http::StatusCode;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn b64url_nopad(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::with_capacity((input.len() * 4 + 2) / 3);
        let mut i = 0;
        while i + 3 <= input.len() {
            let n =
                ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
            out.push(TABLE[(n & 63) as usize] as char);
            i += 3;
        }
        let rem = input.len() - i;
        if rem == 1 {
            let n = (input[i] as u32) << 16;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
        } else if rem == 2 {
            let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        }
        out
    }

    let agy_cid = "1071006060591-onlyagyclient000000000000000000.apps.googleusercontent.com";
    let agy_sec = format!("{}{}", "GOCSPX-", "OnlyAgyClientSecret123456789");
    let gemini_aud = "681255809395-missinggeminicli00000000000000.apps.googleusercontent.com";

    let token_calls = Arc::new(AtomicUsize::new(0));
    let calls_srv = token_calls.clone();
    let app = Router::new().route(
        "/token",
        post(move || {
            let c = calls_srv.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": "invalid_grant",
                        "error_description": "Token issued to a different client"
                    })),
                )
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("mock addr");
    let mock_base = format!("http://127.0.0.1:{}", addr.port());
    let mock_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tmp_hub = tempfile::tempdir().expect("hub dir");
    let tmp_home = tempfile::tempdir().expect("home dir");
    // 故意不在 tmp_home 放 ~/.gemini/oauth_client.json，仅在 preferences 中配置 Antigravity 客户端
    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(0),
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");

    let dead_node_id = "n_dead_copilot_audit".to_string();
    {
        let mut d = srv.coordinator.doc.lock().unwrap();
        d.preferences.agy_oauth_client_id = Some(agy_cid.to_string());
        d.preferences.agy_oauth_client_secret = Some(agy_sec);
        d.nodes.push(ProxyNode {
            id: dead_node_id.clone(),
            name: "测试离线节点".to_string(),
            group: "测试".to_string(),
            protocol: ProxyProtocol::SOCKS5,
            host: "127.0.0.1".to_string(),
            port: 1,
            enabled: true,
            status: "online".to_string(),
            ..ProxyNode::default()
        });
        if let Some(seat) = d.seats.iter_mut().find(|s| s.id == "vscode-copilot") {
            seat.bound_node_id = Some(dead_node_id.clone());
        }
        let _ = srv.coordinator.store.save(&d);
    }
    {
        let mut ep = srv.coordinator.oauth_endpoint_override.lock().unwrap();
        *ep = Some((format!("{mock_base}/token"), format!("{mock_base}/userinfo")));
    }

    let base = srv.base_url();
    let client = authed_client(srv.api_token());

    let h = b64url_nopad(br#"{"alg":"RS256","typ":"JWT"}"#);
    let p = b64url_nopad(
        json!({
            "iss": "https://accounts.google.com",
            "aud": gemini_aud,
            "email": "native.gemini@gmail.com",
            "exp": 1_774_463_011i64
        })
        .to_string()
        .as_bytes(),
    );
    let gemini_creds = json!({
        "access_token": "ya29.expired",
        "token_type": "Bearer",
        "id_token": format!("{h}.{p}.sig"),
        "expiry_date": 1_774_463_010_082i64,
        "refresh_token": "1//03native-gemini-rt"
    })
    .to_string();

    // 1. 先 skipVerify=true 导入原生 Gemini CLI 账号，再调用单账号检活 -> 应直接 428 拦截，绝不盲刷也不误标 revoked
    let imp_skip: Value = client
        .post(format!("{base}/api/accounts/gemini-cli/import"))
        .json(&json!({ "rawText": gemini_creds, "skipVerify": true }))
        .send()
        .await
        .expect("import skip")
        .json()
        .await
        .expect("import skip json");
    assert_eq!(imp_skip["importedCount"], 1);
    let gm_id = {
        let d = srv.coordinator.doc.lock().unwrap();
        d.accounts
            .iter()
            .find(|a| a.platform == "gemini-cli" && a.email == "native.gemini@gmail.com")
            .expect("gm acct")
            .id
            .clone()
    };

    let refresh_resp = client
        .post(format!("{base}/api/accounts/gemini-cli/{gm_id}/refresh"))
        .json(&json!({}))
        .send()
        .await
        .expect("refresh gm");
    assert_eq!(refresh_resp.status().as_u16(), 428);
    let refresh_body: Value = refresh_resp.json().await.expect("refresh body");
    let msg = refresh_body["message"].as_str().unwrap_or("");
    assert!(msg.contains(gemini_aud));
    assert!(msg.contains("gemini-cli"));
    assert_eq!(token_calls.load(Ordering::SeqCst), 0);
    {
        let d = srv.coordinator.doc.lock().unwrap();
        let acct = d.accounts.iter().find(|a| a.id == gm_id).unwrap();
        assert_ne!(acct.status, "revoked");
        assert_eq!(acct.status, "unverified");
    }

    // 2. 外部导出包包含非 RT 刷新平台（Copilot：oauth_token 会同时填充 rt 与 at），当配额校验失败时绝不能假阳性标为 valid
    let external_copilot_bundle = json!({
        "exported_at": "2026-08-01T14:55:53Z",
        "accounts": [
            {
                "name": "copilot-audit-user",
                "platform": "copilot",
                "type": "oauth",
                "credentials": {
                    "oauth_token": "ghu_dead_copilot_token_audit_001",
                    "user": "copilot-audit-user"
                }
            }
        ]
    })
    .to_string();
    let ext_imp: Value = client
        .post(format!("{base}/api/accounts/copilot/import"))
        .json(&json!({
            "rawText": external_copilot_bundle,
            "skipVerify": false,
            "boundNodeId": dead_node_id
        }))
        .send()
        .await
        .expect("import external copilot")
        .json()
        .await
        .expect("import external copilot json");
    assert_eq!(ext_imp["importedCount"], 1);
    {
        let d = srv.coordinator.doc.lock().unwrap();
        let cp = d
            .accounts
            .iter()
            .find(|a| a.platform == "copilot")
            .expect("copilot saved");
        assert_eq!(cp.status, "unverified");
        assert!(cp.last_refreshed_at.is_none());
    }

    // 3. 补上 Gemini CLI 客户端配置后，刷新真吊销（invalid_grant）的原生账号：仅应向匹配 aud 的客户端发 1 次请求，绝不跨客户端拿 Antigravity 重试
    let gemini_sec_for_revoke = format!("{}{}", "GOCSPX-", "GeminiRevokeSecret1234567890");
    std::fs::create_dir_all(tmp_home.path().join(".gemini")).expect("mkdir .gemini");
    std::fs::write(
        tmp_home.path().join(".gemini").join("oauth_client.json"),
        json!({
            "client_id": gemini_aud,
            "client_secret": gemini_sec_for_revoke
        })
        .to_string(),
    )
    .expect("write gemini oauth_client.json");

    let revoked_resp = client
        .post(format!("{base}/api/accounts/gemini-cli/{gm_id}/refresh"))
        .json(&json!({}))
        .send()
        .await
        .expect("refresh revoked gm");
    assert_eq!(revoked_resp.status().as_u16(), 401);
    assert_eq!(
        token_calls.load(Ordering::SeqCst),
        1,
        "已匹配 aud 时绝不应在吊销后继续拿 Antigravity Client 发第二次跨客户端请求"
    );
    {
        let d = srv.coordinator.doc.lock().unwrap();
        let acct = d.accounts.iter().find(|a| a.id == gm_id).unwrap();
        assert_eq!(acct.status, "revoked");
    }

    mock_handle.abort();
    srv.shutdown();
}

#[tokio::test]
async fn account_membership_expires_at_patch_validate_persist_and_clear() {
    use aph_core::{AccountQuotaSnapshot, HubStateStore, ManagedAccount};

    let tmp_hub = tempfile::tempdir().expect("hub dir");
    let tmp_home = tempfile::tempdir().expect("home dir");
    let store = HubStateStore::new(Some(tmp_hub.path())).expect("init store");
    let mut init_doc = store.load_or_create_default().expect("default doc");
    for s in &mut init_doc.seats {
        s.enabled = false;
    }

    let agy = ManagedAccount {
        id: "acct_mem_agy".to_string(),
        platform: "antigravity".to_string(),
        email: "member.agy@gmail.com".to_string(),
        plan_tier: Some("PRO".to_string()),
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    let codex = ManagedAccount {
        id: "acct_mem_codex".to_string(),
        platform: "codex".to_string(),
        email: "member.codex@openai.test".to_string(),
        plan_tier: Some("PLUS".to_string()),
        quota: Some(AccountQuotaSnapshot {
            plan_tier: Some("PLUS".to_string()),
            subscription_expires_at: Some("2027-02-10".to_string()),
            ..AccountQuotaSnapshot::default()
        }),
        status: "valid".to_string(),
        ..ManagedAccount::default()
    };
    init_doc.accounts = vec![agy, codex];
    store.save(&init_doc).expect("save seeded doc");

    let srv = start_hub_server(HubHostOptions {
        custom_hub_dir: Some(tmp_hub.path().to_path_buf()),
        custom_user_home: Some(tmp_home.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: None,
        override_bind_port: Some(0),
        ..HubHostOptions::default()
    })
    .await
    .expect("start hub");
    let base = srv.base_url();
    let client = authed_client(srv.api_token());

    // 1. 非法/畸形日期必须返回 400
    for bad in ["2026-02-30", "2027-01-24Tinvalid", "+2027-01-24", "2027-01-24 trailing"] {
        let bad_resp = client
            .patch(format!("{base}/api/accounts/antigravity/acct_mem_agy"))
            .json(&json!({ "membershipExpiresAt": bad }))
            .send()
            .await
            .expect("patch invalid date");
        assert_eq!(bad_resp.status().as_u16(), 400, "应拒绝畸形日期: {bad}");
    }

    // 2. 合法日期成功保存并在编辑其他字段时保持不被误清
    let set_resp: Value = client
        .patch(format!("{base}/api/accounts/antigravity/acct_mem_agy"))
        .json(&json!({ "membershipExpiresAt": "2027/1/9" }))
        .send()
        .await
        .expect("patch valid date")
        .json()
        .await
        .expect("json");
    assert_eq!(set_resp["membershipExpiresAt"], "2027-01-09");

    let keep_resp: Value = client
        .patch(format!("{base}/api/accounts/antigravity/acct_mem_agy"))
        .json(&json!({ "label": "年卡主力" }))
        .send()
        .await
        .expect("patch label only")
        .json()
        .await
        .expect("json");
    assert_eq!(keep_resp["label"], "年卡主力");
    assert_eq!(keep_resp["membershipExpiresAt"], "2027-01-09");

    // 3. 显式清空后返回空值（含多平台同步清空上游自动回退值）
    let clear_agy: Value = client
        .patch(format!("{base}/api/accounts/antigravity/acct_mem_agy"))
        .json(&json!({ "clearMembershipExpiresAt": true }))
        .send()
        .await
        .expect("clear agy expiry")
        .json()
        .await
        .expect("json");
    assert!(clear_agy.get("membershipExpiresAt").is_none() || clear_agy["membershipExpiresAt"].is_null());

    let clear_codex: Value = client
        .patch(format!("{base}/api/accounts/codex/acct_mem_codex"))
        .json(&json!({ "clearMembershipExpiresAt": true }))
        .send()
        .await
        .expect("clear codex expiry")
        .json()
        .await
        .expect("json");
    assert!(clear_codex.get("membershipExpiresAt").is_none() || clear_codex["membershipExpiresAt"].is_null());

    // 4. 模拟后台刷新再次写回上游自动字段：已显式清空的账号不得复活；手动重新设置后恢复生效
    {
        let mut d = srv.coordinator.doc.lock().unwrap();
        let codex_mut = d.accounts.iter_mut().find(|a| a.id == "acct_mem_codex").unwrap();
        codex_mut
            .provider_meta
            .insert("subscription_active_until".to_string(), "2027-03-01".to_string());
        codex_mut.quota = Some(AccountQuotaSnapshot {
            plan_tier: Some("PLUS".to_string()),
            subscription_expires_at: Some("2027-03-01".to_string()),
            ..AccountQuotaSnapshot::default()
        });
        assert!(codex_mut.to_public_dto(None, None).membership_expires_at.is_none());
    }
    let reset_codex: Value = client
        .patch(format!("{base}/api/accounts/codex/acct_mem_codex"))
        .json(&json!({ "membershipExpiresAt": "2027-12-31" }))
        .send()
        .await
        .expect("reset codex expiry")
        .json()
        .await
        .expect("json");
    assert_eq!(reset_codex["membershipExpiresAt"], "2027-12-31");

    srv.shutdown();
}
