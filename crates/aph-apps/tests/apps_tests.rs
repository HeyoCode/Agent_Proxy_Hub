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

    // 验证纯直连态下 Gemini Desktop 自动采用模式 B（独立桌面容器直连 :17913，绝不给原版 Gemini.exe 传 --proxy-server）
    let hub_dir = dir.path().join("hub");
    let svc_gem = AppProxyTakeoverService::new(
        Some(dir.path()),
        Some(&dir.path().join("roaming_empty")),
        Some(&hub_dir),
        Some(Box::new(|_| false)),
        Some(false),
    );
    let seats_gem = create_default_seats();
    let gem_seat = seats_gem.iter().find(|s| s.id == "gemini-desktop").unwrap();
    let (ok, _, status) = svc_gem.set_takeover(gem_seat, true);
    assert!(ok && status.is_taken_over);
    assert!(status.mode_summary.contains("模式 B"));
    let script_path = status.target_path.expect("gemini launcher target_path");
    let script_body = fs::read_to_string(&script_path).expect("gemini launcher script");
    assert!(script_body.contains("--app=https://gemini.google.com"));
    assert!(script_body.contains("profiles\\gemini-desktop\\default") || script_body.contains("profiles/gemini-desktop/default"));
    assert!(script_body.contains("--proxy-server=http://127.0.0.1:17913"));
    assert!(
        script_body
            .lines()
            .filter(|l| !l.trim_start_matches('\u{feff}').trim_start().starts_with('#'))
            .all(|l| !l.contains("Gemini.exe"))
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


#[test]
fn clash_bridge_script_and_yaml_idempotent_patch_and_byte_exact_restore() {
    // 1. Clash Verge Script.js 幂等注入、端口动态更新与字节级干净还原
    let orig_js = "// Define main function (script entry)\r\n\r\nfunction main(config, profileName) {\r\n  // keep user logic\r\n  return config;\r\n}\r\n";
    let js_p1 = patch_clash_script_js(orig_js, 17913, false);
    assert!(js_p1.contains(SCRIPT_BLOCK_START));
    assert!(js_p1.contains("APH-Gemini-Desktop"));
    assert!(js_p1.contains("PROCESS-NAME,AgentProxyHub.exe,DIRECT"));
    assert!(js_p1.contains("PROCESS-NAME,sing-box.exe,DIRECT"));
    assert!(js_p1.contains("PROCESS-NAME,Gemini.exe,APH-Gemini-Desktop"));
    assert!(js_p1.contains("PROCESS-NAME,GeminiAppLauncher.exe,APH-Gemini-Desktop"));
    assert_eq!(extract_bridged_port_from_script_js(&js_p1), Some(17913));

    // 重复注入完全幂等
    let js_p1_again = patch_clash_script_js(&js_p1, 17913, false);
    assert_eq!(js_p1_again, js_p1);
    assert_eq!(js_p1_again.matches(SCRIPT_BLOCK_START).count(), 1);

    // 端口变更后自动平滑刷新
    let js_p2 = patch_clash_script_js(&js_p1_again, 17988, false);
    assert_eq!(extract_bridged_port_from_script_js(&js_p2), Some(17988));
    assert!(!js_p2.contains("17913"));

    // 一键剥离后字节级等于原始 Script.js
    let js_restored = strip_clash_script_js(&js_p2);
    assert_eq!(js_restored, orig_js);

    // 2. Clash Verge Rev 0-缩进运行时 YAML 幂等注入、防环路置顶与字节级还原
    let orig_yaml_zero_indent = "mixed-port: 7897\nsocks-port: 7890\n# 用户头部注释保留\nproxies:\n- name: 🇯🇵 日本家宽\n  type: ss\n  server: 198.51.100.8\n  port: 8388\nrules:\n- DOMAIN-SUFFIX,github.com,Proxy\n- MATCH,Proxy\n";
    let y1 = patch_clash_runtime_yaml(orig_yaml_zero_indent, 17913, false);
    assert_eq!(extract_bridged_port_from_yaml(&y1), Some(17913));
    // 验证防环路规则与 Gemini 规则必须位于原有 DOMAIN-SUFFIX / MATCH 之前
    let pos_aph_direct = y1.find("- PROCESS-NAME,AgentProxyHub.exe,DIRECT").unwrap();
    let pos_sing_direct = y1.find("- PROCESS-NAME,sing-box.exe,DIRECT").unwrap();
    let pos_gemini = y1.find("- PROCESS-NAME,Gemini.exe,APH-Gemini-Desktop").unwrap();
    let pos_orig_rule = y1.find("- DOMAIN-SUFFIX,github.com,Proxy").unwrap();
    assert!(pos_aph_direct < pos_gemini && pos_sing_direct < pos_gemini);
    assert!(pos_gemini < pos_orig_rule);

    // 多次重复注入与改端口后字节级还原
    let y1_idem = patch_clash_runtime_yaml(&y1, 17913, false);
    assert_eq!(y1_idem, y1);
    let y2 = patch_clash_runtime_yaml(&y1_idem, 17955, false);
    assert_eq!(extract_bridged_port_from_yaml(&y2), Some(17955));
    assert_eq!(strip_clash_runtime_yaml(&y2), orig_yaml_zero_indent);

    // 3. 兼容 2-空格缩进列表与空数组 proxies: [] / rules: []
    let orig_yaml_indented = "mixed-port: 7890\r\nproxies:\r\n  - name: NodeA\r\nrules:\r\n  - MATCH,DIRECT\r\n";
    let yi = patch_clash_runtime_yaml(orig_yaml_indented, 17913, true);
    assert!(yi.contains("  - PROCESS-NAME,AgentProxyHub,DIRECT\r\n"));
    assert!(yi.contains("  - PROCESS-NAME,Gemini,APH-Gemini-Desktop\r\n"));
    assert_eq!(strip_clash_runtime_yaml(&yi), orig_yaml_indented);

    let orig_yaml_empty = "mixed-port: 7897\nproxies: []\nrules: []\n";
    let ye = patch_clash_runtime_yaml(orig_yaml_empty, 17913, false);
    assert_eq!(extract_bridged_port_from_yaml(&ye), Some(17913));
    assert_eq!(strip_clash_runtime_yaml(&ye), orig_yaml_empty);

    // 4. 系统代理端口解析（Windows 注册表多协议串 & macOS scutil 输出）
    assert_eq!(
        parse_windows_proxy_server_ports("127.0.0.1:7897"),
        vec![7897]
    );
    assert_eq!(
        parse_windows_proxy_server_ports(
            "http=127.0.0.1:7897;https=localhost:7897;socks=127.0.0.1:7890;ftp=192.168.1.2:8080"
        ),
        vec![7897, 7890]
    );
    let scutil_sample = "<dictionary> {\n  HTTPEnable : 1\n  HTTPPort : 7897\n  HTTPProxy : 127.0.0.1\n  SOCKSEnable : 1\n  SOCKSPort : 7890\n  SOCKSProxy : 127.0.0.1\n}\n";
    let mac_proxy = parse_macos_scutil_proxy(scutil_sample);
    assert!(mac_proxy.enabled);
    assert_eq!(mac_proxy.local_ports, vec![7897, 7890]);
}

#[test]
fn chromium_host_priority_and_isolated_container_cmdline_guard() {
    let dir = TempDir::new().unwrap();
    let local = dir.path().join("local");
    let pf = dir.path().join("pf");
    let pf86 = dir.path().join("pf86");

    let chrome = pf
        .join("Google")
        .join("Chrome")
        .join("Application")
        .join("chrome.exe");
    let edge = pf86
        .join("Microsoft")
        .join("Edge")
        .join("Application")
        .join("msedge.exe");
    let brave = local
        .join("BraveSoftware")
        .join("Brave-Browser")
        .join("Application")
        .join("brave.exe");
    for p in [&chrome, &edge, &brave] {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"").unwrap();
    }

    // 优先级校验：Google Chrome > Microsoft Edge > Brave
    let (_, l1) = resolve_chromium_app_host_executable(&local, &pf, &pf86, false).unwrap();
    assert_eq!(l1, "Google Chrome");
    fs::remove_file(&chrome).unwrap();
    let (_, l2) = resolve_chromium_app_host_executable(&local, &pf, &pf86, false).unwrap();
    assert_eq!(l2, "Microsoft Edge");
    fs::remove_file(&edge).unwrap();
    let (_, l3) = resolve_chromium_app_host_executable(&local, &pf, &pf86, false).unwrap();
    assert_eq!(l3, "Brave");

    // 隔离容器命令行校验：绝不误伤用户日常浏览器或 --type=renderer 子进程
    assert!(!is_gemini_chromium_container_cmdline(&[
        "chrome.exe".into(),
        "https://gemini.google.com".into(),
    ]));
    assert!(!is_gemini_chromium_container_cmdline(&[
        "chrome.exe".into(),
        "--type=renderer".into(),
        r"--user-data-dir=C:\Users\me\.agent-proxy-hub\profiles\gemini-desktop\default".into(),
    ]));
    let container_args = build_gemini_chromium_container_args(
        &dir.path()
            .join(".agent-proxy-hub")
            .join("profiles")
            .join("gemini-desktop")
            .join("default"),
        "http://127.0.0.1:17913",
        "<-loopback>;localhost;127.0.0.1",
        true,
    );
    let mut full_cmd = vec!["chrome.exe".to_string()];
    full_cmd.extend(container_args);
    assert!(is_gemini_chromium_container_cmdline(&full_cmd));
}

#[test]
fn gemini_desktop_dual_mode_routing_and_mock_mihomo_hot_reload() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    // 启动隔离的本地 Mock Mihomo External Controller（强制校验 Bearer Secret）
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let reload_hits = Arc::new(AtomicUsize::new(0));
    let last_reload_body = Arc::new(std::sync::Mutex::new(String::new()));
    let stop_flag = Arc::new(AtomicBool::new(false));

    let reload_hits_bg = Arc::clone(&reload_hits);
    let last_body_bg = Arc::clone(&last_reload_body);
    let stop_bg = Arc::clone(&stop_flag);
    let server_handle = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(800)));
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        continue;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let authed = req.lines().any(|l| {
                        l.trim()
                            .eq_ignore_ascii_case("Authorization: Bearer mock-secret-xyz")
                    });
                    if !authed {
                        let _ = stream.write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        continue;
                    }
                    if req.starts_with("GET /version ") {
                        let body = r#"{"meta":true,"version":"alpha-mock-test"}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else if req.starts_with("PUT /configs?force=true ") {
                        if let Some((_, body_part)) = req.split_once("\r\n\r\n") {
                            *last_body_bg.lock().unwrap() = body_part.to_string();
                        }
                        reload_hits_bg.fetch_add(1, Ordering::SeqCst);
                        let _ = stream.write_all(
                            b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
                        );
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });

    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let roaming = dir.path().join("roaming");
    let local = dir.path().join("local");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&roaming).unwrap();
    fs::create_dir_all(&local).unwrap();

    // 准备模拟的官方 Gemini.exe 与本地 Chrome 宿主
    let native_gemini = local
        .join("Google")
        .join("Gemini")
        .join("app-1.24.1")
        .join("Gemini.exe");
    fs::create_dir_all(native_gemini.parent().unwrap()).unwrap();
    fs::write(&native_gemini, b"").unwrap();

    let local_chrome = local
        .join("Google")
        .join("Chrome")
        .join("Application")
        .join("chrome.exe");
    fs::create_dir_all(local_chrome.parent().unwrap()).unwrap();
    fs::write(&local_chrome, b"").unwrap();

    // 准备模拟的 Clash Verge Rev 目录（全部位于临时目录）
    let clash_dir = roaming.join("io.github.clash-verge-rev.clash-verge-rev");
    let profiles_dir = clash_dir.join("profiles");
    fs::create_dir_all(&profiles_dir).unwrap();
    let script_js_path = profiles_dir.join("Script.js");
    let runtime_yaml_path = clash_dir.join("clash-verge.yaml");

    let initial_script = "function main(config, profileName) {\n  return config;\n}\n";
    let initial_yaml = format!(
        "mixed-port: 7897\nsocks-port: 7890\nexternal-controller: '{mock_addr}'\nsecret: 'mock-secret-xyz'\nproxies:\n- name: JP-Home\n  type: socks5\n  server: 127.0.0.1\n  port: 1080\nrules:\n- MATCH,JP-Home\n"
    );
    fs::write(&script_js_path, initial_script).unwrap();
    fs::write(&runtime_yaml_path, &initial_yaml).unwrap();

    let svc = AppProxyTakeoverService::new(
        Some(&home),
        Some(&roaming),
        Some(&local),
        Some(Box::new(|_| false)),
        Some(false),
    );
    let seats = create_default_seats();
    let mut gem_seat = seats
        .iter()
        .find(|s| s.id == "gemini-desktop")
        .unwrap()
        .clone();

    // 场景 1（防假阳性测试）：Mihomo 控制面在线，但系统代理 = 关 且 TUN = 关（纯直连桌面态）
    svc.set_clash_probe_overrides(Some(ClashProbeOverrides {
        system_proxy: Some(SystemProxyState {
            enabled: false,
            proxy_server: "127.0.0.1:7897".to_string(),
            local_ports: vec![7897],
        }),
        tun_interface_up: Some(false),
        extra_pipe_candidates: Vec::new(),
        disable_os_pipe_enumeration: true,
    }));
    let st_direct = svc.inspect_seat(&gem_seat);
    assert!(
        st_direct.mode_summary.contains("模式 B"),
        "Clash 后台挂起但未开系统代理和 TUN 时绝不能误走模式 A: {}",
        st_direct.mode_summary
    );
    let (ok_b, msg_b, st_b_on) = svc.set_takeover(&gem_seat, true);
    assert!(ok_b && st_b_on.is_taken_over);
    assert!(msg_b.contains("独立桌面容器直连模式"));
    assert_eq!(reload_hits.load(Ordering::SeqCst), 0);

    // 场景 2：用户在 Clash 开启了系统代理（指向 7897），立即感知切换至模式 A 并无损热桥接
    svc.set_clash_probe_overrides(Some(ClashProbeOverrides {
        system_proxy: Some(SystemProxyState {
            enabled: true,
            proxy_server: "127.0.0.1:7897".to_string(),
            local_ports: vec![7897],
        }),
        tun_interface_up: Some(false),
        extra_pipe_candidates: Vec::new(),
        disable_os_pipe_enumeration: true,
    }));
    let st_clash_pending = svc.inspect_seat(&gem_seat);
    assert!(st_clash_pending.mode_summary.contains("模式 A"));
    assert!(!st_clash_pending.is_taken_over);

    let (ok_a, msg_a, st_a_on) = svc.set_takeover(&gem_seat, true);
    assert!(ok_a && st_a_on.is_taken_over, "mode A takeover failed: {msg_a}");
    assert!(msg_a.contains("热桥接"));
    assert_eq!(reload_hits.load(Ordering::SeqCst), 1);
    assert!(
        last_reload_body
            .lock()
            .unwrap()
            .contains("clash-verge.yaml")
    );

    let patched_yaml = fs::read_to_string(&runtime_yaml_path).unwrap();
    let patched_js = fs::read_to_string(&script_js_path).unwrap();
    assert_eq!(extract_bridged_port_from_yaml(&patched_yaml), Some(17913));
    assert_eq!(extract_bridged_port_from_script_js(&patched_js), Some(17913));

    // 场景 3：席位端口修改为 17966 后，sync_if_taken_over 自动同步并再次触发热重载
    gem_seat.local_port = 17966;
    svc.sync_if_taken_over(&gem_seat);
    assert_eq!(reload_hits.load(Ordering::SeqCst), 2);
    assert_eq!(
        extract_bridged_port_from_yaml(&fs::read_to_string(&runtime_yaml_path).unwrap()),
        Some(17966)
    );

    // 场景 4：点击「还原默认」后，Script.js 与 clash-verge.yaml 100% 字节级恢复原状并热重载
    let (ok_restore, _, st_restored) = svc.set_takeover(&gem_seat, false);
    assert!(ok_restore && !st_restored.is_taken_over);
    assert_eq!(reload_hits.load(Ordering::SeqCst), 3);
    assert_eq!(fs::read_to_string(&script_js_path).unwrap(), initial_script);
    assert_eq!(fs::read_to_string(&runtime_yaml_path).unwrap(), initial_yaml);

    stop_flag.store(true, Ordering::Relaxed);
    let _ = server_handle.join();
}


#[test]
fn clash_bridge_safe_paths_payload_fallback_and_transactional_rollback() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    // 1. 验证活跃命名管道名在内存 payload 副本中被自动对齐，防止 Clash Verge Service 失联
    let raw_pipe_yaml = "mixed-port: 7897\nexternal-controller-pipe: \\\\.\\pipe\\verge-mihomo-sidecar-release-abc\nproxies:\n- name: P1\n";
    let sanitized = sanitize_yaml_payload_for_endpoint(
        raw_pipe_yaml,
        &ClashControlEndpoint::NamedPipe(r"\\.\pipe\verge-mihomo-production-abc".to_string()),
    );
    assert!(sanitized.contains(r"external-controller-pipe: \\.\pipe\verge-mihomo-production-abc"));
    assert!(!sanitized.contains("sidecar-release"));

    // 2. 启动模拟 Clash Verge Service (Mihomo v1.19.6+ SAFE_PATHS 沙箱) 的 Mock 控制器
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let force_500 = Arc::new(AtomicBool::new(false));
    let payload_reload_hits = Arc::new(AtomicUsize::new(0));
    let last_payload_yaml = Arc::new(std::sync::Mutex::new(String::new()));
    let stop_flag = Arc::new(AtomicBool::new(false));

    let force_500_bg = Arc::clone(&force_500);
    let payload_hits_bg = Arc::clone(&payload_reload_hits);
    let last_yaml_bg = Arc::clone(&last_payload_yaml);
    let stop_bg = Arc::clone(&stop_flag);
    let server = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(1200)));
                    let mut req_buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0usize;
                    while let Ok(n) = stream.read(&mut chunk) {
                        if n == 0 {
                            break;
                        }
                        req_buf.extend_from_slice(&chunk[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                let head = String::from_utf8_lossy(&req_buf[..pos]);
                                for l in head.lines() {
                                    if let Some((k, v)) = l.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(he) = header_end {
                            if req_buf.len() >= he + content_len {
                                break;
                            }
                        }
                    }
                    let req_str = String::from_utf8_lossy(&req_buf);
                    if req_str.starts_with("GET /version ") {
                        let body = r#"{"meta":true,"version":"alpha-safe-paths"}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else if req_str.starts_with("PUT /configs?force=true ") {
                        if force_500_bg.load(Ordering::SeqCst) {
                            let body = r#"{"message":"simulated reload failure"}"#;
                            let resp = format!(
                                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(resp.as_bytes());
                            continue;
                        }
                        let body_part = req_str.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                        let parsed: serde_json::Value =
                            serde_json::from_str(body_part).unwrap_or_default();
                        let path_val = parsed.get("path").and_then(|v| v.as_str()).unwrap_or("");
                        let payload_val = parsed.get("payload").and_then(|v| v.as_str()).unwrap_or("");
                        if !path_val.is_empty() {
                            let err = r#"{"message":"path is not subpath of home directory or SAFE_PATHS: C:\\Users\\test\\clash-verge.yaml \n allowed paths: [C:\\ProgramData\\clash-verge-service\\users\\abc\\runtime]"}"#;
                            let resp = format!(
                                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                err.len(),
                                err
                            );
                            let _ = stream.write_all(resp.as_bytes());
                        } else if !payload_val.is_empty() {
                            *last_yaml_bg.lock().unwrap() = payload_val.to_string();
                            payload_hits_bg.fetch_add(1, Ordering::SeqCst);
                            let _ = stream.write_all(
                                b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
                            );
                        } else {
                            let _ = stream.write_all(
                                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });

    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let roaming = dir.path().join("roaming");
    let local = dir.path().join("local");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&roaming).unwrap();
    fs::create_dir_all(&local).unwrap();

    let native_gemini = local
        .join("Google")
        .join("Gemini")
        .join("app-1.24.1")
        .join("Gemini.exe");
    fs::create_dir_all(native_gemini.parent().unwrap()).unwrap();
    fs::write(&native_gemini, b"").unwrap();

    let clash_dir = roaming.join("io.github.clash-verge-rev.clash-verge-rev");
    let profiles_dir = clash_dir.join("profiles");
    fs::create_dir_all(&profiles_dir).unwrap();
    let script_js_path = profiles_dir.join("Script.js");
    let runtime_yaml_path = clash_dir.join("clash-verge.yaml");
    let initial_script = "function main(config, profileName) {\n  return config;\n}\n";
    let initial_yaml = format!(
        "mixed-port: 7897\nexternal-controller: '{mock_addr}'\nproxies:\n- name: JP\n  type: socks5\n  server: 127.0.0.1\n  port: 1080\nrules:\n- MATCH,JP\n"
    );
    fs::write(&script_js_path, initial_script).unwrap();
    fs::write(&runtime_yaml_path, &initial_yaml).unwrap();

    let svc = AppProxyTakeoverService::new(
        Some(&home),
        Some(&roaming),
        Some(&local),
        Some(Box::new(|_| false)),
        Some(false),
    );
    svc.set_clash_probe_overrides(Some(ClashProbeOverrides {
        system_proxy: Some(SystemProxyState {
            enabled: true,
            proxy_server: "127.0.0.1:7897".to_string(),
            local_ports: vec![7897],
        }),
        tun_interface_up: Some(false),
        extra_pipe_candidates: Vec::new(),
        disable_os_pipe_enumeration: true,
    }));

    let seats = create_default_seats();
    let gem_seat = seats.iter().find(|s| s.id == "gemini-desktop").unwrap();

    // 场景 A：热重载遭遇 HTTP 500 时，必须完整回滚 Script.js 与 clash-verge.yaml（零残留）
    force_500.store(true, Ordering::SeqCst);
    let (ok_fail, msg_fail, st_fail) = svc.set_takeover(gem_seat, true);
    assert!(!ok_fail && !st_fail.is_taken_over);
    assert!(msg_fail.contains("HTTP 500"));
    assert_eq!(fs::read_to_string(&script_js_path).unwrap(), initial_script);
    assert_eq!(fs::read_to_string(&runtime_yaml_path).unwrap(), initial_yaml);

    // 场景 B：恢复 SAFE_PATHS 沙箱模式，自动从 path HTTP 400 无缝切换 payload 内存热重载并成功
    force_500.store(false, Ordering::SeqCst);
    let (ok_on, msg_on, st_on) = svc.set_takeover(gem_seat, true);
    assert!(ok_on && st_on.is_taken_over, "SAFE_PATHS payload fallback failed: {msg_on}");
    assert_eq!(payload_reload_hits.load(Ordering::SeqCst), 1);
    {
        let sent_yaml = last_payload_yaml.lock().unwrap();
        assert!(sent_yaml.contains("APH-Gemini-Desktop"));
        assert!(sent_yaml.contains("PROCESS-NAME,AgentProxyHub.exe,DIRECT"));
        assert!(sent_yaml.contains("PROCESS-NAME,Gemini.exe,APH-Gemini-Desktop"));
    }

    // 场景 C：「还原默认」同样经 payload 热重载无缝恢复，且文件字节级还原
    let (ok_off, _, st_off) = svc.set_takeover(gem_seat, false);
    assert!(ok_off && !st_off.is_taken_over);
    assert_eq!(payload_reload_hits.load(Ordering::SeqCst), 2);
    assert!(!last_payload_yaml.lock().unwrap().contains("APH-Gemini-Desktop"));
    assert_eq!(fs::read_to_string(&script_js_path).unwrap(), initial_script);
    assert_eq!(fs::read_to_string(&runtime_yaml_path).unwrap(), initial_yaml);

    stop_flag.store(true, Ordering::Relaxed);
    let _ = server.join();
}

#[test]
fn antigravity_unified_credential_priority_and_macos_security_stdin_escaping() {
    use aph_apps::{
        build_antigravity_credential_payload_ext, format_macos_security_add_password_stdin,
        read_local_antigravity_credential, write_local_antigravity_credential,
        AntigravityTokenBundle,
    };

    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let gemini_dir = home.join(".gemini");
    fs::create_dir_all(gemini_dir.join("antigravity")).unwrap();

    let legacy_bundle = AntigravityTokenBundle {
        access_token: "ya29.legacy_access".to_string(),
        token_type: "Bearer".to_string(),
        refresh_token: "1//0gLegacyRefreshToken".to_string(),
        expiry: "2026-12-30T00:00:00Z".to_string(),
        expiry_timestamp: 1_800_000_000,
        id_token: None,
        email: Some("legacy@gmail.com".to_string()),
    };
    let unified_bundle = AntigravityTokenBundle {
        access_token: "ya29.unified_access".to_string(),
        token_type: "Bearer".to_string(),
        refresh_token: "1//0gUnifiedRefreshToken".to_string(),
        expiry: "2026-12-30T00:00:00Z".to_string(),
        expiry_timestamp: 1_800_000_000,
        id_token: None,
        email: Some("unified@gmail.com".to_string()),
    };

    // 1. Unified payload 必须携带 "unified": true 字段
    let unified_bytes =
        build_antigravity_credential_payload_ext(&unified_bundle, Some(2500), true).unwrap();
    let unified_json: serde_json::Value = serde_json::from_slice(&unified_bytes).unwrap();
    assert_eq!(unified_json["unified"], true);
    assert_eq!(unified_json["id_token_email"], "unified@gmail.com");

    // 2. 同时存在 legacy 与 unified 文件时，读取必须优先命中 unified（复现并修复旧靶标滞后问题）
    let legacy_bytes =
        build_antigravity_credential_payload_ext(&legacy_bundle, None, false).unwrap();
    fs::write(gemini_dir.join("jetski-standalone-oauth-token"), &legacy_bytes).unwrap();
    fs::write(
        gemini_dir.join("jetski-standalone-oauth-token-unified"),
        &unified_bytes,
    )
    .unwrap();
    let read_back = read_local_antigravity_credential(Some(home), false)
        .unwrap()
        .expect("should read unified credential");
    assert_eq!(read_back.email.as_deref(), Some("unified@gmail.com"));
    assert_eq!(read_back.refresh_token, "1//0gUnifiedRefreshToken");

    // 3. 写入新号时双写 legacy + unified 文件，随后读回即为最新账号
    let next_bundle = AntigravityTokenBundle {
        access_token: "ya29.next_access".to_string(),
        token_type: "Bearer".to_string(),
        refresh_token: "1//0gNextRefreshToken".to_string(),
        expiry: "2026-12-31T00:00:00Z".to_string(),
        expiry_timestamp: 1_800_086_400,
        id_token: None,
        email: Some("switched@gmail.com".to_string()),
    };
    let targets = write_local_antigravity_credential(&next_bundle, Some(home), false).unwrap();
    assert!(targets
        .iter()
        .any(|t| t.contains("jetski-standalone-oauth-token-unified")));
    assert!(targets
        .iter()
        .any(|t| t.ends_with("jetski-standalone-oauth-token")));
    let after_write = read_local_antigravity_credential(Some(home), false)
        .unwrap()
        .unwrap();
    assert_eq!(after_write.email.as_deref(), Some("switched@gmail.com"));
    assert_eq!(after_write.refresh_token, "1//0gNextRefreshToken");

    // 4. macOS Keychain stdin 构造转义与防换行注入校验
    let cmd = format_macos_security_add_password_stdin(
        "gemini",
        "antigravity-unified",
        r#"{"tok":"a\"b\\c"}"#,
    )
    .unwrap();
    assert!(cmd.starts_with("add-generic-password -U -s \"gemini\" -a \"antigravity-unified\" -w "));
    assert!(cmd.ends_with('\n'));
    assert!(format_macos_security_add_password_stdin("gemini", "acct", "bad\nline").is_err());
    assert!(format_macos_security_add_password_stdin("gemini", "acct", "bad\0nul").is_err());
}
