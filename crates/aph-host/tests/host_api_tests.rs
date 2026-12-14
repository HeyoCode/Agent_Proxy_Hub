//! `aph-host` 端到端集成测试：在隔离临时目录 + 动态端口 `0` 上拉起完整 Axum 控制面，
//! 验证探活、环回安全守卫（DNS Rebinding / CSRF 拦截）、节点/席位/偏好/统计/维护 API 全链路。

use aph_host::{start_hub_server, HubHostOptions};
use serde_json::{json, Value};
use tempfile::TempDir;

#[tokio::test]
async fn host_rest_api_and_security_guard_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let opts = HubHostOptions {
        custom_hub_dir: Some(tmp.path().join(".agent-proxy-hub")),
        custom_user_home: Some(tmp.path().to_path_buf()),
        custom_wwwroot: None,
        verify_port: Some(18999), // 预览隔离模式：绝不监听业务席位端口、绝不修改本机配置
        override_bind_port: Some(0), // 分配动态空闲端口
    };

    let srv = start_hub_server(opts).await.expect("启动嵌入式测试控制面失败");
    let base = srv.base_url();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. /api/health
    let health: Value = client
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
