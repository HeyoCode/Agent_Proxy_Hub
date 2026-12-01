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

    // 6. 切号（autoRestart=false）写入隔离临时主目录的 jetski-standalone-oauth-token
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
    let token_file = tmp_home
        .path()
        .join(".gemini")
        .join("jetski-standalone-oauth-token");
    assert!(token_file.is_file());
    let file_raw = std::fs::read_to_string(&token_file).expect("read written token file");
    assert!(file_raw.contains("ya29.mock-fresh-access-token"));
    assert!(file_raw.contains("1//0gRealRefreshTokenTest1234567890"));

    // 7. 删除账号
    let del: Value = client
        .delete(format!("{base}/api/accounts/antigravity/{acct_id}"))
        .send()
        .await
        .expect("delete")
        .json()
        .await
        .expect("delete json");
    assert_eq!(del["removed"], 1);

    srv.shutdown();
    mock_handle.abort();
}
