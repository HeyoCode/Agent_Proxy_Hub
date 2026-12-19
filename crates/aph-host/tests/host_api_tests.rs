//! `aph-host` 端到端集成测试：在隔离临时目录 + 动态端口 `0` 上拉起完整 Axum 控制面，
//! 验证探活、环回安全守卫（DNS Rebinding / CSRF 拦截）、节点/席位/偏好/统计/维护 API 全链路。

use aph_host::{start_hub_server, HubHostOptions};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Value};
use tempfile::TempDir;

fn authed_client(token: &str) -> reqwest::Client {
    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static("x-aph-token"),
        HeaderValue::from_str(token).unwrap(),
    );
    reqwest::Client::builder()
        .no_proxy()
        .default_headers(headers)
        .build()
        .unwrap()
}

#[tokio::test]
async fn host_rest_api_and_security_guard_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let hub_dir = tmp.path().join(".agent-proxy-hub");
    let opts = HubHostOptions {
        custom_hub_dir: Some(hub_dir.clone()),
        custom_user_home: Some(tmp.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(18999), // 预览隔离模式：绝不监听业务席位端口、绝不修改本机配置
        override_bind_port: Some(0), // 分配动态空闲端口
        ..HubHostOptions::default()
    };

    let srv = start_hub_server(opts).await.expect("启动嵌入式测试控制面失败");
    let base = srv.base_url();
    let raw_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let client = authed_client(srv.api_token());

    // 0. H-01 会话令牌落盘与鉴权校验：/api/health 豁免，其余 API 缺/错 Token 一律 401
    let disk_token = std::fs::read_to_string(hub_dir.join("runtime").join("api.token"))
        .expect("runtime/api.token should be written");
    assert_eq!(disk_token.trim(), srv.api_token());

    let unauth_ov = raw_client
        .get(format!("{base}/api/overview"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_ov.status().as_u16(), 401);

    let bad_tok_post = raw_client
        .post(format!("{base}/api/seats/toggle-all"))
        .header("X-APH-Token", "invalid-token-0000")
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_tok_post.status().as_u16(), 401);

    let bearer_ok = raw_client
        .get(format!("{base}/api/overview"))
        .header("Authorization", format!("Bearer {}", srv.api_token()))
        .send()
        .await
        .unwrap();
    assert_eq!(bearer_ok.status().as_u16(), 200);

    // M-03: 默认安全策略下禁止订阅直连拉取环回或云元数据地址
    let ssrf_sub = client
        .post(format!("{base}/api/nodes/fetch-subscription"))
        .json(&json!({ "url": "http://169.254.169.254/latest/meta-data/" }))
        .send()
        .await
        .unwrap();
    assert_ne!(ssrf_sub.status().as_u16(), 200);

    // 1. /api/health（免 Token 探活）
    let health: Value = raw_client
        .get(format!("{base}/api/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["version"], aph_core::ProjectMetadata::VERSION);

    // 2. 环回安全守卫：拦截跨站 Origin 写请求（返回 403）
    let csrf_resp = client
        .post(format!("{base}/api/seats/toggle-all"))
        .header("Origin", "https://evil.example.com")
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(csrf_resp.status().as_u16(), 403);

    // 允许 Tauri 原生 Origin
    let tauri_resp = client
        .get(format!("{base}/api/overview"))
        .header("Origin", "http://tauri.localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(tauri_resp.status().as_u16(), 200);
    let overview: Value = tauri_resp.json().await.unwrap();
    assert_eq!(overview["seats"].as_array().unwrap().len(), 23);

    // 3. 手动添加节点并确认响应密码脱敏
    let added: Value = client
        .post(format!("{base}/api/nodes/manual"))
        .json(&json!({
            "protocol": "SOCKS5",
            "name": "Test-US-01",
            "group": "测试组",
            "host": "203.0.113.10",
            "port": 1080,
            "username": "alice",
            "password": "super-secret-password"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let node_id = added["id"].as_str().unwrap().to_string();
    assert_eq!(added["password"], Value::Null);
    assert_eq!(added["hasCredential"], true);

    // 4. 绑定节点到席位
    let updated_seat: Value = client
        .put(format!("{base}/api/seats/claude"))
        .json(&json!({ "boundNodeId": node_id, "enabled": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated_seat["boundNodeId"], node_id);
    assert_eq!(updated_seat["enabled"], true);

    // 5. 换号归零统计起点 + 清除
    let reset_resp: Value = client
        .post(format!("{base}/api/stats/quota-reset-since/claude"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(reset_resp["resetSince"].is_string());

    let clear_resp: Value = client
        .post(format!("{base}/api/stats/quota-reset-since/claude?clear=true"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(clear_resp["resetSince"].is_null());

    // 6. 统计大盘 + 维护统计
    let dash: Value = client
        .get(format!("{base}/api/stats/dashboard?range=today"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dash["range"], "today");
    assert_eq!(dash["activityHeatmap"].as_array().unwrap().len(), 365);

    let maint: Value = client
        .get(format!("{base}/api/maintenance/stats"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(maint["hubDir"].is_string());

    // 7. 删除节点
    let del: Value = client
        .delete(format!("{base}/api/nodes/{node_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del["removed"], 1);

    // 8. 验证前端静态资源可从默认 web/dist 正常提供服务
    let wwwroot = aph_host::resolve_wwwroot(None).expect("应能解析到 web/dist 静态目录");
    assert!(
        wwwroot.ends_with(std::path::Path::new("web").join("dist")),
        "开发态静态目录应指向 web/dist，实际为: {}",
        wwwroot.display()
    );
    assert!(
        wwwroot.join("index.html").is_file(),
        "web/dist 下应存在已构建的 index.html"
    );
    // 验证显式 custom_wwwroot 优先级高于默认探测
    let custom_dir = tmp.path().join("custom-static");
    std::fs::create_dir_all(&custom_dir).unwrap();
    assert_eq!(
        aph_host::resolve_wwwroot(Some(&custom_dir)).as_deref(),
        Some(custom_dir.as_path())
    );
    // 验证 macOS 标准 .app Bundle 资源目录（Contents/MacOS/AgentProxyHub -> Contents/Resources/wwwroot）
    let fake_app_contents = tmp.path().join("AgentProxyHub.app").join("Contents");
    let fake_mac_exe = fake_app_contents.join("MacOS").join("AgentProxyHub");
    let fake_mac_res_wwwroot = fake_app_contents.join("Resources").join("wwwroot");
    std::fs::create_dir_all(fake_mac_exe.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&fake_mac_res_wwwroot).unwrap();
    std::fs::write(fake_mac_res_wwwroot.join("index.html"), "<!doctype html>").unwrap();
    assert_eq!(
        aph_host::resolve_wwwroot_with_context(None, Some(&fake_mac_exe), None).as_deref(),
        Some(fake_mac_res_wwwroot.as_path())
    );
    // 验证同级 Contents/MacOS/wwwroot（Windows 或旧布局）存在时依然兼容
    let fake_sibling_wwwroot = fake_app_contents.join("MacOS").join("wwwroot");
    std::fs::create_dir_all(&fake_sibling_wwwroot).unwrap();
    assert_eq!(
        aph_host::resolve_wwwroot_with_context(None, Some(&fake_mac_exe), None).as_deref(),
        Some(fake_sibling_wwwroot.as_path())
    );
    let index_resp = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(index_resp.status().as_u16(), 200);
    let index_html = index_resp.text().await.unwrap();
    assert!(index_html.contains("<!doctype html>") || index_html.contains("<!DOCTYPE html>"));

    // 9. 验证 /api/system/version-jump 动态从 CHANGELOG.md 提取当前版本亮点，并支持 en / ru / zh-CN 三语
    {
        let mut doc = srv.coordinator.doc.lock().unwrap();
        doc.preferences.last_run_version = Some("2.8.2".to_string());
    }
    let vj1: Value = client
        .get(format!("{base}/api/system/version-jump?lang=zh-CN"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(vj1["jumped"], true);
    assert_eq!(vj1["previousVersion"], "2.8.2");
    assert_eq!(vj1["currentVersion"], aph_core::ProjectMetadata::VERSION);
    let hl = vj1["highlights"].as_array().expect("highlights array");
    assert!(!hl.is_empty());
    assert!(hl.iter().all(|v| !v.as_str().unwrap_or("").contains("38px 通栏")));
    // 二次查询不再重复弹窗
    let vj2: Value = client
        .get(format!("{base}/api/system/version-jump?lang=zh-CN"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(vj2["jumped"], false);

    // 验证英语与俄语版本亮点接口与语言偏好持久化
    {
        let mut doc = srv.coordinator.doc.lock().unwrap();
        doc.preferences.last_run_version = Some("2.8.3".to_string());
    }
    let vj_en: Value = client
        .get(format!("{base}/api/system/version-jump?lang=en"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(vj_en["jumped"], true);
    let hl_en = vj_en["highlights"].as_array().unwrap();
    assert!(!hl_en.is_empty());
    assert!(hl_en[0].as_str().unwrap().is_ascii() || hl_en[0].as_str().unwrap().contains("7d"));

    {
        let mut doc = srv.coordinator.doc.lock().unwrap();
        doc.preferences.last_run_version = Some("2.8.3".to_string());
    }
    let vj_ru: Value = client
        .get(format!("{base}/api/system/version-jump?lang=ru"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(vj_ru["jumped"], true);
    let hl_ru = vj_ru["highlights"].as_array().unwrap();
    assert!(!hl_ru.is_empty());
    assert!(hl_ru[0].as_str().unwrap().chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)));

    // 10. 验证界面语言偏好默认值与持久化更新（system -> ru -> zh-CN）
    let pref0: Value = client
        .get(format!("{base}/api/preferences"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pref0["language"], "system");

    let pref_ru: Value = client
        .put(format!("{base}/api/preferences"))
        .json(&json!({ "language": "ru" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pref_ru["language"], "ru");

    // 验证旧版 state.json（存在 lastRunVersion 但无 language）平滑迁移为 zh-CN
    let legacy_dir = TempDir::new().unwrap();
    let legacy_store = aph_core::HubStateStore::new(Some(legacy_dir.path())).unwrap();
    std::fs::write(
        legacy_store.state_path(),
        r#"{"preferences":{"lastRunVersion":"2.8.4"}}"#,
    )
    .unwrap();
    let migrated = legacy_store.load_or_create_default().unwrap();
    assert_eq!(migrated.preferences.language, "zh-CN");

    srv.shutdown();
}

#[tokio::test]
async fn delete_subscription_batch_removes_unbound_nodes_and_protects_bound_nodes() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    // 1. 启动本地模拟订阅源服务（2 条真实线路 + 1 条到期提示伪节点）
    let sub_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sub_port = sub_listener.local_addr().unwrap().port();
    let sub_body = concat!(
        "socks5://user:pass@203.0.113.21:1080#JP-Bound\n",
        "socks5://user:pass@203.0.113.22:1080#SG-Unbound\n",
        "socks5://user:pass@203.0.113.23:1080#剩余流量：120 GB\n"
    );
    tokio::spawn(async move {
        while let Ok((mut s, _)) = sub_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sub_body}",
                    sub_body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    let tmp = TempDir::new().unwrap();
    let opts = HubHostOptions {
        custom_hub_dir: Some(tmp.path().join(".agent-proxy-hub")),
        custom_user_home: Some(tmp.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(18998),
        override_bind_port: Some(0),
        allow_loopback_subscription: true,
    };
    let srv = start_hub_server(opts).await.expect("启动嵌入式测试控制面失败");
    let base = srv.base_url();
    let client = authed_client(srv.api_token());

    // 2. 托管导入订阅源
    let upsert_resp: Value = client
        .post(format!("{base}/api/subscriptions"))
        .json(&json!({
            "name": "测试机场",
            "url": format!("http://127.0.0.1:{sub_port}/sub"),
            "group": "测试订阅池",
            "autoRefreshHours": 6
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sub_id = upsert_resp["subscription"]["id"].as_str().unwrap().to_string();

    // 3. 查出导入节点，将 JP-Bound 绑定到 claude 席位
    let nodes_before: Vec<Value> = client
        .get(format!("{base}/api/nodes"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bound_node_id = nodes_before
        .iter()
        .find(|n| n["name"] == "JP-Bound")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let unbound_node_id = nodes_before
        .iter()
        .find(|n| n["name"] == "SG-Unbound")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let bind_resp = client
        .put(format!("{base}/api/seats/claude"))
        .json(&json!({ "boundNodeId": bound_node_id, "enabled": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(bind_resp.status().as_u16(), 200);

    // 4. 删除订阅源并勾选 removeNodes=true
    let del_resp: Value = client
        .delete(format!("{base}/api/subscriptions/{sub_id}?removeNodes=true"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del_resp["removed"], 1);
    assert_eq!(del_resp["removedNodes"], 1);
    assert_eq!(del_resp["removedInfoEntries"], 1);
    assert_eq!(del_resp["keptBoundNodes"], 1);

    // 5. 校验未绑定节点和提示伪节点已删除，已绑定节点安全保留且解除 sourceSubscriptionId
    let nodes_after: Vec<Value> = client
        .get(format!("{base}/api/nodes"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!nodes_after.iter().any(|n| n["id"] == unbound_node_id));
    assert!(!nodes_after.iter().any(|n| n["isInfoEntry"] == true));
    let kept = nodes_after.iter().find(|n| n["id"] == bound_node_id).unwrap();
    assert!(kept["sourceSubscriptionId"].is_null());

    srv.shutdown();
}
