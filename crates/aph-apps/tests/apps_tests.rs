use aph_apps::*;
use aph_core::*;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use tempfile::TempDir;

#[test]
fn jsonc_patcher_preserves_comments_and_restores_cleanly() {
    let original = r#"{
  // 用户主题注释必须保留
  "workbench.colorTheme": "Default Dark Modern",
  /* 多行块注释
     也不能丢失 */
  "editor.fontSize": 14,
}
"#;
    let updates = vec![
        ("http.proxy".to_string(), json!("http://127.0.0.1:17894")),
        ("http.proxySupport".to_string(), json!("override")),
    ];
    let patched = try_patch_object_in_place(original, &[], &updates).unwrap();
    assert!(patched.contains("// 用户主题注释必须保留"));
    assert!(patched.contains("/* 多行块注释"));
    let parsed = parse_jsonc(&patched).unwrap();
    assert_eq!(parsed["http.proxy"], "http://127.0.0.1:17894");
    assert_eq!(parsed["editor.fontSize"], 14);

    let mut backup = HashMap::new();
    backup.insert(
        "http.proxy".to_string(),
        BackupEntry {
            existed: false,
            raw_json: None,
        },
    );
    backup.insert(
        "http.proxySupport".to_string(),
        BackupEntry {
            existed: false,
            raw_json: None,
        },
    );
    let restored = try_restore_properties_in_place(&patched, &[], &backup).unwrap();
    assert!(restored.contains("// 用户主题注释必须保留"));
    assert!(restored.contains("/* 多行块注释"));
    let parsed_after = parse_jsonc(&restored).unwrap();
    assert!(parsed_after.get("http.proxy").is_none());
    assert_eq!(parsed_after["editor.fontSize"], 14);
}

#[tokio::test]
async fn takeover_claude_cursor_zed_antigravity_and_guards() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let roaming = dir.path().join("roaming");
    let local = dir.path().join("local");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&roaming).unwrap();
    fs::create_dir_all(&local).unwrap();

    // 预置带注释的 Cursor settings.json 与 Antigravity-Zh-Auto 启动脚本
    let cursor_cfg = roaming.join("Cursor").join("User").join("settings.json");
    fs::create_dir_all(cursor_cfg.parent().unwrap()).unwrap();
    fs::write(
        &cursor_cfg,
        "{\n  // keep me\n  \"editor.tabSize\": 2\n}\n",
    )
    .unwrap();

    let agy_ps1 = local.join("Antigravity-Zh-Auto").join("run-launch.ps1");
    fs::create_dir_all(agy_ps1.parent().unwrap()).unwrap();
    fs::write(
        &agy_ps1,
        "$ErrorActionPreference = 'Stop'\r\nWrite-Host 'Launch AGY'\r\n",
    )
    .unwrap();

    let svc = AppProxyTakeoverService::new(
        Some(&home),
        Some(&roaming),
        Some(&local),
        Some(Box::new(|_| false)),
        Some(false),
    );

    let seats = create_default_seats();
    assert_eq!(seats.len(), 23);

    // 1. Claude Code 接管 + 还原
    let claude = seats.iter().find(|s| s.id == "claude").unwrap();
    let (ok, _, st_on) = svc.set_takeover(claude, true);
    assert!(ok && st_on.is_taken_over);
    let claude_json = fs::read_to_string(home.join(".claude/settings.json")).unwrap();
    assert!(claude_json.contains("http://127.0.0.1:17891"));
    let (ok_off, _, st_off) = svc.set_takeover(claude, false);
    assert!(ok_off && !st_off.is_taken_over);

    // 2. Cursor JSONC 接管保留注释 + 还原
    let cursor = seats.iter().find(|s| s.id == "cursor").unwrap();
    let (ok_c, _, st_c) = svc.set_takeover(cursor, true);
    assert!(ok_c && st_c.is_taken_over);
    assert!(fs::read_to_string(&cursor_cfg).unwrap().contains("// keep me"));
    let (ok_c2, _, st_c2) = svc.set_takeover(cursor, false);
    assert!(ok_c2 && !st_c2.is_taken_over);
    let after_c = fs::read_to_string(&cursor_cfg).unwrap();
    assert!(after_c.contains("// keep me"));
    assert!(!after_c.contains("http.proxy"));

    // 3. Antigravity 探活守卫注入 + 禁止强杀重启
    let agy = seats.iter().find(|s| s.id == "agy").unwrap();
    let (ok_a, _, st_a) = svc.set_takeover(agy, true);
    assert!(ok_a && st_a.is_taken_over);
    let ps1_text = fs::read_to_string(&agy_ps1).unwrap();
    assert!(ps1_text.contains("WaitOne(150)"));
    assert!(ps1_text.contains("17893"));

    let (restart_ok, restart_msg) = svc.graceful_restart_with_proxy(agy).await;
    assert!(!restart_ok);
    assert!(restart_msg.contains("禁止"));

    let (ok_a2, _, st_a2) = svc.set_takeover(agy, false);
    assert!(ok_a2 && !st_a2.is_taken_over);
    assert!(!fs::read_to_string(&agy_ps1).unwrap().contains("WaitOne(150)"));

    // 4. 全部 23 席位均可安全巡检
    let all_status = svc.inspect_all(&seats);
    assert_eq!(all_status.len(), 23);
}

#[test]
fn desktop_codex_filtering_and_wt_encoded_command() {
    assert!(is_bundled_desktop_codex_path(Some(
        r"C:\Program Files\WindowsApps\OpenAI.Codex_1.2.3\app\resources\codex.exe"
    )));
    assert!(!is_bundled_desktop_codex_path(Some(
        r"C:\Users\me\AppData\Roaming\npm\codex.exe"
    )));

    // 验证 Windows Terminal 使用 -EncodedCommand 且 UTF-16LE 解码与原脚本完全一致
    let script = "$env:HTTP_PROXY='http://127.0.0.1:17892'; Write-Host '中文测试'";
    let (exe, args) = build_windows_interactive_shell_args(script, "pwsh.exe", Some("wt.exe"));
    assert_eq!(exe, "wt.exe");
    assert_eq!(args[0], "-w");
    assert_eq!(args[5], "-EncodedCommand");
    let decoded_bytes = BASE64.decode(&args[6]).unwrap();
    let utf16: Vec<u16> = decoded_bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    assert_eq!(String::from_utf16(&utf16).unwrap(), script);

    // 验证 ChatGPT Desktop MSIX Alias 探测优先级
    let dir = TempDir::new().unwrap();
    let alias = dir
        .path()
        .join("local")
        .join("Microsoft")
        .join("WindowsApps")
        .join("chatgpt-desktop.exe");
    fs::create_dir_all(alias.parent().unwrap()).unwrap();
    fs::write(&alias, b"").unwrap();
    let found = resolve_chatgpt_desktop_executable(&dir.path().join("local"), &dir.path().join("pf"));
    assert_eq!(found.as_deref(), Some(alias.to_string_lossy().as_ref()));

    // 验证 Gemini Desktop 版本目录按语义版本优先选择最新 Electron 实进程（1.24.1 > 1.9.0 > 根目录启动器）
    let gem_root = dir.path().join("local").join("Google").join("Gemini");
    let gem_stub = gem_root.join("Gemini.exe");
    let gem_old = gem_root.join("app-1.9.0").join("Gemini.exe");
    let gem_new = gem_root.join("app-1.24.1").join("Gemini.exe");
    fs::create_dir_all(gem_old.parent().unwrap()).unwrap();
    fs::create_dir_all(gem_new.parent().unwrap()).unwrap();
    fs::write(&gem_stub, b"").unwrap();
    fs::write(&gem_old, b"").unwrap();
    fs::write(&gem_new, b"").unwrap();
    let found_gem = resolve_gemini_desktop_executable(&dir.path().join("local"), &dir.path().join("pf"));
    assert_eq!(found_gem.as_deref(), Some(gem_new.to_string_lossy().as_ref()));

    // 删除版本目录后应平滑回退到根目录 Gemini.exe
    fs::remove_dir_all(gem_old.parent().unwrap()).unwrap();
    fs::remove_dir_all(gem_new.parent().unwrap()).unwrap();
    let found_gem_fallback = resolve_gemini_desktop_executable(&dir.path().join("local"), &dir.path().join("pf"));
    assert_eq!(found_gem_fallback.as_deref(), Some(gem_stub.to_string_lossy().as_ref()));

    // 验证 Gemini Desktop 接管脚本绝不包含官方禁止的 --proxy-server 参数，且保留独立代理环境变量
    let hub_dir = dir.path().join("hub");
    let svc_gem = AppProxyTakeoverService::new(
        Some(dir.path()),
        Some(&dir.path().join("local")),
        Some(&hub_dir),
        Some(Box::new(|_| false)),
        Some(false),
    );
    let seats_gem = create_default_seats();
    let gem_seat = seats_gem.iter().find(|s| s.id == "gemini-desktop").unwrap();
    let (ok, _, status) = svc_gem.set_takeover(gem_seat, true);
    assert!(ok);
    let script_path = status.target_path.expect("gemini launcher target_path");
    let script_body = fs::read_to_string(&script_path).expect("gemini launcher script");
    assert!(script_body.contains("http://127.0.0.1:17913"));
    assert!(
        script_body
            .lines()
            .filter(|l| !l.trim_start_matches('\u{feff}').trim_start().starts_with('#'))
            .all(|l| !l.contains("--proxy-server"))
    );
}

#[test]
fn instance_manager_path_guard_and_safe_trash_delete() {
    let dir = TempDir::new().unwrap();
    let hub_dir = dir.path().join("hub");
    let store = Arc::new(HubStateStore::new(Some(&hub_dir)).unwrap());
    let takeover = Arc::new(AppProxyTakeoverService::new(
        Some(dir.path()),
        None,
        None,
        Some(Box::new(|_| false)),
        Some(false),
    ));
    let mgr = AppInstanceManager::new(store, takeover);

    let managed_root = hub_dir.join("profiles");
    let valid_inst_dir = managed_root.join("cursor").join("inst-abc12345");
    let outside_dir = dir.path().join("user-important-data");
    fs::create_dir_all(&valid_inst_dir).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();

    assert!(AppInstanceManager::is_inside_managed_instances_root(
        Some(valid_inst_dir.to_string_lossy().as_ref()),
        Some(&managed_root)
    ));
    assert!(!AppInstanceManager::is_inside_managed_instances_root(
        Some(outside_dir.to_string_lossy().as_ref()),
        Some(&managed_root)
    ));
    // 防目录穿越
    let traversal = managed_root.join("cursor").join("..").join("..").join("..").join("user-important-data");
    assert!(!AppInstanceManager::is_inside_managed_instances_root(
        Some(traversal.to_string_lossy().as_ref()),
        Some(&managed_root)
    ));

    let mut doc = create_default_document();
    let inst = mgr
        .create_instance(
            &mut doc,
            "cursor",
            "工作号",
            Some(valid_inst_dir.to_string_lossy().as_ref()),
            None,
            None,
            None,
        )
        .unwrap();
    assert!(inst.local_port >= INSTANCE_PORT_BASE);

    let (ok, msg) = mgr.delete_instance(&mut doc, &inst.id, true, Some(&managed_root));
    assert!(ok);
    assert!(msg.contains("回收区"));
    assert!(!valid_inst_dir.exists());
    assert!(hub_dir.join("trash").exists());
}
