use aph_core::*;
use aph_net::*;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn build_tls_client_hello(sni: &str) -> Vec<u8> {
    let sni_bytes = sni.as_bytes();
    let mut ext_sni = Vec::new();
    let list_len = (1 + 2 + sni_bytes.len()) as u16;
    ext_sni.extend_from_slice(&0x0000u16.to_be_bytes());
    ext_sni.extend_from_slice(&(2 + list_len).to_be_bytes());
    ext_sni.extend_from_slice(&list_len.to_be_bytes());
    ext_sni.push(0x00);
    ext_sni.extend_from_slice(&(sni_bytes.len() as u16).to_be_bytes());
    ext_sni.extend_from_slice(sni_bytes);

    let mut body = Vec::new();
    body.extend_from_slice(&[0x03, 0x03]); // TLS 1.2
    body.extend_from_slice(&[0x11; 32]); // Random
    body.push(0x00); // Session ID len
    body.extend_from_slice(&2u16.to_be_bytes());
    body.extend_from_slice(&[0x13, 0x01]); // Cipher suite
    body.push(0x01);
    body.push(0x00); // Compression
    body.extend_from_slice(&(ext_sni.len() as u16).to_be_bytes());
    body.extend_from_slice(&ext_sni);

    let mut handshake = Vec::new();
    handshake.push(0x01); // ClientHello
    let hs_len = body.len() as u32;
    handshake.push(((hs_len >> 16) & 0xFF) as u8);
    handshake.push(((hs_len >> 8) & 0xFF) as u8);
    handshake.push((hs_len & 0xFF) as u8);
    handshake.extend_from_slice(&body);

    let mut record = Vec::new();
    record.push(0x16); // Handshake
    record.extend_from_slice(&[0x03, 0x01]);
    record.extend_from_slice(&(handshake.len() as u16).to_be_bytes());
    record.extend_from_slice(&handshake);
    record
}

#[test]
fn sni_and_fake_ip_validation() {
    assert!(is_fake_ip("198.18.0.1"));
    assert!(is_fake_ip("198.19.255.254"));
    assert!(!is_fake_ip("198.20.0.1"));
    assert!(!is_fake_ip("8.8.8.8"));

    let hello = build_tls_client_hello("api.openai.com");
    assert_eq!(try_extract_sni(&hello).as_deref(), Some("api.openai.com"));

    // 注入控制字符的 SNI 必须被拒绝
    let evil = build_tls_client_hello("evil.com\r\nHost: bad");
    assert!(try_extract_sni(&evil).is_none());
}

#[test]
fn loopback_security_guard_blocks_rebinding_and_cswsh() {
    assert!(LoopbackSecurityGuard::is_allowed_request(
        Some("127.0.0.1:17880"),
        "GET",
        Some("http://127.0.0.1:17880"),
        true
    ));
    assert!(LoopbackSecurityGuard::is_allowed_request(
        Some("[::1]:17880"),
        "POST",
        Some("tauri://localhost"),
        true
    ));
    assert!(!LoopbackSecurityGuard::is_allowed_request(
        None,
        "GET",
        None,
        true
    ));
    assert!(!LoopbackSecurityGuard::is_allowed_request(
        Some("[::1]evil.com"),
        "GET",
        None,
        true
    ));
    assert!(!LoopbackSecurityGuard::is_allowed_request(
        Some("127.0.0.1:17880"),
        "GET",
        Some("https://evil.example.com"),
        true
    ));
    assert!(!LoopbackSecurityGuard::is_allowed_request(
        Some("127.0.0.1:17880"),
        "POST",
        Some("null"),
        true
    ));
    assert!(!LoopbackSecurityGuard::is_allowed_request(
        Some("127.0.0.1:17880"),
        "GET",
        Some("file://127.0.0.1/index.html"),
        true
    ));
}

#[test]
fn dns_wire_query_validation() {
    let (q, tx) = build_dns_query("api.anthropic.com", 1).unwrap();
    assert_eq!(u16::from_be_bytes([q[0], q[1]]), tx);
    // 超长标签 > 63 字节必须拒绝
    let too_long = format!("{}.com", "a".repeat(64));
    assert!(build_dns_query(&too_long, 1).is_err());
}

#[tokio::test]
async fn trojan_sha224_and_shadowsocks_aead_roundtrip_and_truncation() {
    // FIPS 180-4 SHA-224("abc") 标准向量
    assert_eq!(
        compute_sha224_hex("abc"),
        "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"
    );
    let hdr = build_trojan_connect_header("secret", "api.openai.com", 443).unwrap();
    assert!(hdr.starts_with(compute_sha224_hex("secret").as_bytes()));
    assert!(hdr.ends_with(b"\r\n"));

    // 三种 AEAD 算法全双工大块往返测试
    for method in ["aes-256-gcm", "aes-128-gcm", "chacha20-ietf-poly1305"] {
        let (a, b) = tokio::io::duplex(65536);
        let mut client = ShadowsocksAeadStream::new(a, method, "p@ssword-123").unwrap();
        let mut server = ShadowsocksAeadStream::new(b, method, "p@ssword-123").unwrap();

        let payload: Vec<u8> = (0..40_000).map(|i| (i % 251) as u8).collect();
        let payload_clone = payload.clone();

        let writer = tokio::spawn(async move {
            client.write_all(&payload_clone).await.unwrap();
            client.flush().await.unwrap();
            client.shutdown().await.unwrap();
        });

        let mut received = Vec::new();
        server.read_to_end(&mut received).await.unwrap();
        writer.await.unwrap();
        assert_eq!(received, payload, "AEAD 往返不匹配: {method}");
    }

    // 载荷中途截断必须报错（不得静默返回 0）
    let mut wire = Vec::new();
    {
        let mut w = ShadowsocksAeadStream::new(&mut wire, "aes-256-gcm", "pw").unwrap();
        w.write_all(b"hello world secret data").await.unwrap();
        w.flush().await.unwrap();
    }
    let truncated = &wire[..wire.len() - 5];
    let mut r = ShadowsocksAeadStream::new(Cursor::new(truncated), "aes-256-gcm", "pw").unwrap();
    let mut out = Vec::new();
    let err = r.read_to_end(&mut out).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
}

#[test]
fn importer_parses_uris_folded_base64_and_clash_yaml_with_alpn() {
    let uri_block = "\
trojan://pass123@hk.example.com:443?sni=hk.cdn.com&allowInsecure=1#香港Trojan
vless://11111111-2222-3333-4444-555555555555@us.example.com:443?security=reality&pbk=PUBKEY&sid=1234&fp=chrome&alpn=h2,http/1.1#美西Reality
hy2://hy2pw@jp.example.com:8443?sni=jp.cdn.com&alpn=h3#日本HY2
tuic://22222222-3333-4444-5555-666666666666:tuicpw@sg.example.com:443?alpn=h3#新加坡TUIC
";
    // 折叠多行 Base64（每 32 字符换行）
    let b64 = B64.encode(uri_block);
    let folded: String = b64
        .as_bytes()
        .chunks(32)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join("\n");

    let res = ProxyNodeImporter::parse(&folded, ProxyProtocol::SOCKS5, "测试池", None);
    assert_eq!(res.valid_count, 4);
    assert_eq!(res.error_count, 0);
    let trojan = res.items[0].node.as_ref().unwrap();
    assert!(trojan.allow_insecure);
    assert!(!trojan.insecure_approved, "新导入 allowInsecure 节点默认未批准");

    // Clash YAML 多行列表 alpn 对 vless / hysteria2 / tuic 的完整透传
    let clash_yaml = r#"
proxies:
  - name: "HY2-JP"
    type: hysteria2
    server: jp.example.com
    port: 443
    password: secret
    alpn:
      - h3
      - h2
  - name: "TUIC-SG"
    type: tuic
    server: sg.example.com
    port: 443
    uuid: 11111111-2222-3333-4444-555555555555
    password: pw
    alpn: [h3]
  - name: "VLESS-WS"
    type: vless
    server: us.example.com
    port: 443
    uuid: 22222222-3333-4444-5555-666666666666
    tls: true
    network: ws
    alpn:
      - http/1.1
    ws-opts:
      path: /ws?ed=2048
      headers:
        Host: cdn.example.com
"#;
    let yaml_res = ProxyNodeImporter::parse(clash_yaml, ProxyProtocol::SOCKS5, "Clash池", None);
    assert_eq!(yaml_res.valid_count, 3);
    let hy2 = yaml_res.items[0].node.as_ref().unwrap();
    assert_eq!(
        hy2.extra.as_ref().unwrap().get("alpn").map(String::as_str),
        Some("h3,h2")
    );
    let tuic = yaml_res.items[1].node.as_ref().unwrap();
    assert_eq!(
        tuic.extra.as_ref().unwrap().get("alpn").map(String::as_str),
        Some("h3")
    );
    let vless = yaml_res.items[2].node.as_ref().unwrap();
    assert_eq!(
        vless.extra.as_ref().unwrap().get("alpn").map(String::as_str),
        Some("http/1.1")
    );
}

#[test]
fn subscription_sync_locks_drifted_node_used_by_instance() {
    let mut doc = create_default_document();
    let mut sub = SubscriptionSource {
        id: "sub_1".to_string(),
        name: "主订阅".to_string(),
        group: "专线".to_string(),
        url: "https://example.com/sub".to_string(),
        ..SubscriptionSource::default()
    };

    let n1 = ProxyNode {
        id: "node-a".to_string(),
        name: "美西01".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        host: "1.2.3.4".to_string(),
        port: 1080,
        password: Some("old-pw".to_string()),
        source_subscription_id: Some("sub_1".to_string()),
        ..ProxyNode::default()
    };
    doc.nodes.push(n1);
    doc.instances.push(ManagedAppInstance {
        id: "inst-1".to_string(),
        base_seat_id: "cursor".to_string(),
        name: "工作号".to_string(),
        bound_node_id: "node-a".to_string(),
        local_port: 17950,
        ..ManagedAppInstance::default()
    });

    // 订阅刷新后密码变更 -> 应锁定旧节点并标记 cursor 席位漂移
    let updated_n1 = ProxyNode {
        id: "node-new".to_string(),
        name: "美西01".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        host: "1.2.3.4".to_string(),
        port: 1080,
        password: Some("new-pw".to_string()),
        ..ProxyNode::default()
    };
    let diff = SubscriptionSyncEngine::merge_parsed_nodes(&mut doc, &mut sub, vec![updated_n1]);
    assert_eq!(diff.drift_count, 1);
    assert_eq!(diff.added_count, 1);

    let locked = doc.nodes.iter().find(|n| n.id == "node-a").unwrap();
    assert!(locked.name.contains("[快照锁定]"));
    assert!(locked.source_subscription_id.is_none());

    let cursor_seat = doc.seats.iter().find(|s| s.id == "cursor").unwrap();
    assert!(cursor_seat.has_node_drift);
}

#[test]
fn sidecar_schema_and_zip_slip_guard() {
    assert!(is_modern_singbox_version(Some("1.14.0")));
    assert!(is_modern_singbox_version(Some("1.12.0")));
    assert!(!is_modern_singbox_version(Some("1.11.9")));

    let mut extra = HashMap::new();
    extra.insert("publickey".to_string(), "PUB123".to_string());
    extra.insert("address".to_string(), "10.0.0.2/32".to_string());
    let wg = ProxyNode {
        id: "wg1".to_string(),
        name: "WG节点".to_string(),
        protocol: ProxyProtocol::WIREGUARD,
        host: "wg.example.com".to_string(),
        port: 51820,
        password: Some("PRIV123".to_string()),
        extra: Some(extra),
        ..ProxyNode::default()
    };

    let (json_112, ports) = build_bridge_config_json(
        &[wg.clone()],
        Some("Ethernet"),
        &IsolationSettings::default(),
        18020,
        None,
        false,
        true,
    )
    .unwrap();
    assert_eq!(ports.get("wg1"), Some(&18020));
    let v: serde_json::Value = serde_json::from_str(&json_112).unwrap();
    assert!(v.get("endpoints").is_some(), "1.12+ WireGuard 应置于 endpoints");
    assert_eq!(v["dns"]["servers"][0]["type"], "https", "节点域名解析必须走加密 DoH");

    // SS-2022 + multiplex 节点必须自动路由至 sing-box Sidecar 并透传 h2mux/padding
    let mut ss_extra = HashMap::new();
    ss_extra.insert("multiplex".to_string(), "true".to_string());
    ss_extra.insert("mux_protocol".to_string(), "h2mux".to_string());
    ss_extra.insert("mux_padding".to_string(), "true".to_string());
    let ss2022 = ProxyNode {
        id: "ss2022".to_string(),
        name: "美西家宽 SS2022".to_string(),
        protocol: ProxyProtocol::SHADOWSOCKS,
        host: "us-res.example.com".to_string(),
        port: 443,
        method: Some("2022-blake3-aes-128-gcm".to_string()),
        password: Some("BASE64_KEY_16B==".to_string()),
        extra: Some(ss_extra),
        ..ProxyNode::default()
    };
    assert!(ss2022.requires_sidecar_engine(), "SS-2022 必须自动路由至 sing-box Sidecar");
    let (ss_json, ss_ports) = build_bridge_config_json(
        &[ss2022],
        Some("Ethernet"),
        &IsolationSettings::default(),
        18030,
        None,
        false,
        true,
    )
    .unwrap();
    assert_eq!(ss_ports.get("ss2022"), Some(&18030));
    let sv: serde_json::Value = serde_json::from_str(&ss_json).unwrap();
    let ss_out = sv["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["type"] == "shadowsocks")
        .expect("应生成 shadowsocks 出站");
    assert_eq!(ss_out["method"], "2022-blake3-aes-128-gcm");
    assert_eq!(ss_out["multiplex"]["enabled"], true);
    assert_eq!(ss_out["multiplex"]["protocol"], "h2mux");
    assert_eq!(ss_out["multiplex"]["padding"], true);

    // 构造恶意 Zip-Slip 压缩包，必须被严格拒绝
    let dir = TempDir::new().unwrap();
    let bad_zip = dir.path().join("evil.zip");
    {
        let f = std::fs::File::create(&bad_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("../escape/sing-box.exe", opts).unwrap();
        zw.write_all(b"evil").unwrap();
        zw.finish().unwrap();
    }
    let err = extract_from_zip_safe(&bad_zip, &dir.path().join("sing-box.exe"), None).unwrap_err();
    assert!(err.contains("Zip-Slip"));
}

#[tokio::test]
async fn mixed_proxy_server_loopback_forwarding_and_killswitch() {
    // 启动一个本地模拟目标回显服务器
    let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_port = echo_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = echo_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                if let Ok(n) = s.read(&mut buf).await {
                    let _ = s.write_all(&buf[..n]).await;
                }
            });
        }
    });

    let nic = Arc::new(PhysicalNicManager::new(None));
    let dns = Arc::new(CleanDnsResolver::new(Arc::clone(&nic)));
    let connector = Arc::new(UpstreamConnector::new(nic, dns, None));
    let proxy = MixedProxyServer::new(connector);

    let direct_node = ProxyNode {
        id: "direct-phy".to_string(),
        name: "直出".to_string(),
        protocol: ProxyProtocol::DIRECT_PHYSICAL,
        enabled: true,
        ..ProxyNode::default()
    };
    let dead_node = ProxyNode {
        id: "dead-node".to_string(),
        name: "失效节点".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        host: "127.0.0.1".to_string(),
        port: 1, // 不可达端口触发 KillSwitch
        enabled: true,
        ..ProxyNode::default()
    };

    let seat_ok = AppSeat {
        id: "seat-ok".to_string(),
        name: "正常席位".to_string(),
        local_port: 0, // 动态分配空闲端口
        bound_node_id: Some("direct-phy".to_string()),
        enabled: true,
        kill_switch_enabled: true,
        ..AppSeat::default()
    };
    let seat_ks = AppSeat {
        id: "seat-ks".to_string(),
        name: "熔断席位".to_string(),
        local_port: 0,
        bound_node_id: Some("dead-node".to_string()),
        enabled: true,
        kill_switch_enabled: true,
        allow_same_group_failover: false,
        ..AppSeat::default()
    };

    proxy.update_topology(
        &[seat_ok, seat_ks],
        &[direct_node, dead_node],
        &IsolationSettings::default(),
    );

    let ok_port = proxy.get_bound_port("seat-ok").unwrap() as u16;
    let ks_port = proxy.get_bound_port("seat-ks").unwrap() as u16;

    // 1. M-02 安全规则：经由本地代理访问环回地址 127.0.0.1 必须被安全拦截（防绕过 Origin SSRF）
    let mut conn = TcpStream::connect(("127.0.0.1", ok_port)).await.unwrap();
    conn.write_all(format!("CONNECT 127.0.0.1:{echo_port} HTTP/1.1\r\nHost: 127.0.0.1:{echo_port}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut resp = [0u8; 128];
    let n = conn.read(&mut resp).await.unwrap();
    assert!(String::from_utf8_lossy(&resp[..n]).contains("502 Bad Gateway"));

    // 2. 通过 seat-ks 访问外网不可达上游应触发 Fail-Close 熔断并返回 502
    let mut ks_conn = TcpStream::connect(("127.0.0.1", ks_port)).await.unwrap();
    ks_conn
        .write_all(b"CONNECT 203.0.113.10:443 HTTP/1.1\r\nHost: 203.0.113.10:443\r\n\r\n")
        .await
        .unwrap();
    let mut ks_resp = [0u8; 128];
    let kn = ks_conn.read(&mut ks_resp).await.unwrap();
    assert!(String::from_utf8_lossy(&ks_resp[..kn]).contains("502 Bad Gateway"));

    let snaps = proxy.get_traffic_snapshots();
    let ok_snap = snaps.iter().find(|s| s.seat_id == "seat-ok").unwrap();
    assert!(ok_snap.kill_switch_blocked_count >= 1);
    let ks_snap = snaps.iter().find(|s| s.seat_id == "seat-ks").unwrap();
    assert!(ks_snap.kill_switch_blocked_count >= 1);

    proxy.shutdown();
}

#[test]
fn dev_split_domain_matching_locks_ai_and_splits_dev_resources() {
    assert!(is_dev_split_eligible_domain("github.com"));
    assert!(is_dev_split_eligible_domain("objects.githubusercontent.com"));
    assert!(is_dev_split_eligible_domain("registry.npmjs.org"));
    assert!(is_dev_split_eligible_domain("crates.io"));
    assert!(is_dev_split_eligible_domain("marketplace.visualstudio.com"));
    assert!(!is_dev_split_eligible_domain("api.openai.com"));
    assert!(!is_dev_split_eligible_domain("chatgpt.com"));
    assert!(!is_dev_split_eligible_domain("api.anthropic.com"));
    assert!(!is_dev_split_eligible_domain("claude.ai"));
    assert!(!is_dev_split_eligible_domain("challenges.cloudflare.com"));
    assert!(!is_dev_split_eligible_domain("evilgithub.com"));
    assert!(!is_dev_split_eligible_domain("8.8.8.8"));
}

#[test]
fn singbox_detour_l2_to_l2_and_shared_hop1_config_generation() {
    let mut extra_vless = HashMap::new();
    extra_vless.insert("security".to_string(), "tls".to_string());
    let relay_m = ProxyNode {
        id: "node_m".to_string(),
        name: "日本高速 VLESS 中转".to_string(),
        protocol: ProxyProtocol::VLESS,
        host: "relay.example.com".to_string(),
        port: 443,
        username: Some("11111111-1111-1111-1111-111111111111".to_string()),
        extra: Some(extra_vless.clone()),
        enabled: true,
        ..ProxyNode::default()
    };
    let landing_h = ProxyNode {
        id: "node_h".to_string(),
        name: "美国家宽 VLESS 落地".to_string(),
        protocol: ProxyProtocol::VLESS,
        host: "landing.example.com".to_string(),
        port: 443,
        username: Some("22222222-2222-2222-2222-222222222222".to_string()),
        extra: Some(extra_vless),
        enabled: true,
        ..ProxyNode::default()
    };
    let relay_s = ProxyNode {
        id: "node_s".to_string(),
        name: "SOCKS5 中转".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        host: "1.2.3.4".to_string(),
        port: 1080,
        username: Some("u".to_string()),
        password: Some("p".to_string()),
        enabled: true,
        ..ProxyNode::default()
    };
    let landing_y = ProxyNode {
        id: "node_y".to_string(),
        name: "Hysteria2 落地".to_string(),
        protocol: ProxyProtocol::HYSTERIA2,
        host: "hy2.example.com".to_string(),
        port: 8443,
        password: Some("hy2pass".to_string()),
        enabled: true,
        ..ProxyNode::default()
    };
    let mut wg_extra = HashMap::new();
    wg_extra.insert("public_key".to_string(), "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=".to_string());
    wg_extra.insert("address".to_string(), "10.0.0.2/32".to_string());
    let landing_w = ProxyNode {
        id: "node_w".to_string(),
        name: "WireGuard 落地".to_string(),
        protocol: ProxyProtocol::WIREGUARD,
        host: "wg.example.com".to_string(),
        port: 51820,
        password: Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string()),
        extra: Some(wg_extra),
        enabled: true,
        ..ProxyNode::default()
    };

    let chains = vec![
        SidecarChainSpec {
            relay: relay_m.clone(),
            landing: landing_h.clone(),
        },
        SidecarChainSpec {
            relay: relay_s.clone(),
            landing: landing_y.clone(),
        },
        SidecarChainSpec {
            relay: relay_m.clone(),
            landing: landing_w.clone(),
        },
    ];
    let iso = IsolationSettings::default();
    // relay_m 同时在 single_l2_nodes（省流单跳）与 chains 第一跳中出现，必须去重共享同一出站 tag
    let (cfg_json, port_map) = build_bridge_config_json_with_chains(
        &[relay_m.clone()],
        &chains,
        Some("以太网"),
        &iso,
        18020,
        18499,
        None,
        false,
        true,
    )
    .expect("build detour config");

    assert!(port_map.contains_key("node_m"));
    assert!(port_map.contains_key(&chain_bridge_key("node_m", "node_h")));
    assert!(port_map.contains_key(&chain_bridge_key("node_s", "node_y")));
    assert!(port_map.contains_key(&chain_bridge_key("node_m", "node_w")));

    let parsed: serde_json::Value = serde_json::from_str(&cfg_json).expect("valid json");
    let outbounds = parsed["outbounds"].as_array().expect("outbounds array");
    // 验证 out-node_m 只出现一次且绑定了物理网卡
    let node_m_outs: Vec<_> = outbounds
        .iter()
        .filter(|o| o["tag"].as_str() == Some("out-node_m"))
        .collect();
    assert_eq!(node_m_outs.len(), 1);
    assert_eq!(node_m_outs[0]["bind_interface"].as_str(), Some("以太网"));

    // 验证第二跳 VLESS 设置了 detour 且不含 bind_interface 与本地 domain_resolver（防污染远端解析）
    let chain_mh = outbounds
        .iter()
        .find(|o| o["tag"].as_str() == Some("out-chain-node_m--node_h"))
        .expect("chain mh outbound");
    assert_eq!(chain_mh["detour"].as_str(), Some("out-node_m"));
    assert!(chain_mh.get("bind_interface").is_none());
    assert!(chain_mh.get("domain_resolver").is_none());

    // 验证 L1 SOCKS5 -> L2 Hysteria2 detour
    let chain_sy = outbounds
        .iter()
        .find(|o| o["tag"].as_str() == Some("out-chain-node_s--node_y"))
        .expect("chain sy outbound");
    assert_eq!(chain_sy["detour"].as_str(), Some("out-hop1-node_s"));
    assert!(chain_sy.get("bind_interface").is_none());

    // 验证 VLESS -> WireGuard endpoint detour
    let endpoints = parsed["endpoints"].as_array().expect("endpoints array");
    let chain_mw = endpoints
        .iter()
        .find(|e| e["tag"].as_str() == Some("ep-chain-node_m--node_w") || e["tag"].as_str() == Some("out-chain-node_m--node_w"))
        .expect("chain mw endpoint");
    assert_eq!(chain_mw["detour"].as_str(), Some("out-node_m"));
    assert!(chain_mw.get("bind_interface").is_none());

    // 若本机已安装 sing-box，额外运行真实 `sing-box check` 静态实证
    let sb_path = aph_core::default_hub_home_dir()
        .join("bin")
        .join(if cfg!(windows) { "sing-box.exe" } else { "sing-box" });
    if sb_path.is_file() {
        let tmp = tempfile::tempdir().expect("tmp dir");
        let cfg_file = tmp.path().join("detour_verify.json");
        std::fs::write(&cfg_file, &cfg_json).expect("write cfg");
        let status = std::process::Command::new(&sb_path)
            .args(["check", "-c"])
            .arg(&cfg_file)
            .status()
            .expect("run sing-box check");
        assert!(status.success(), "sing-box check should pass for generated detour config");
    }
}

#[tokio::test]
async fn chain_protocol_compatibility_matrix_and_disabled_relay_fail_close() {
    let vless_a = ProxyNode {
        id: "vless_a".to_string(),
        name: "VLESS A".to_string(),
        protocol: ProxyProtocol::VLESS,
        enabled: true,
        ..ProxyNode::default()
    };
    let vless_b = ProxyNode {
        id: "vless_b".to_string(),
        name: "VLESS B".to_string(),
        protocol: ProxyProtocol::VLESS,
        enabled: true,
        ..ProxyNode::default()
    };
    let hy2 = ProxyNode {
        id: "hy2_b".to_string(),
        name: "Hy2 B".to_string(),
        protocol: ProxyProtocol::HYSTERIA2,
        enabled: true,
        ..ProxyNode::default()
    };
    let http_r = ProxyNode {
        id: "http_r".to_string(),
        name: "HTTP Relay".to_string(),
        protocol: ProxyProtocol::HTTP,
        enabled: true,
        ..ProxyNode::default()
    };
    let socks5_r = ProxyNode {
        id: "s5_r".to_string(),
        name: "SOCKS5 Relay".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        enabled: true,
        ..ProxyNode::default()
    };
    let direct_phy = ProxyNode {
        id: "direct-phy".to_string(),
        name: "物理直出".to_string(),
        protocol: ProxyProtocol::DIRECT_PHYSICAL,
        enabled: true,
        ..ProxyNode::default()
    };
    let disabled_relay = ProxyNode {
        id: "dis_r".to_string(),
        name: "禁用中转".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        enabled: false,
        ..ProxyNode::default()
    };

    assert!(ProxyNode::validate_chain_pair(&vless_a, &vless_b).is_ok());
    assert!(ProxyNode::validate_chain_pair(&socks5_r, &hy2).is_ok());
    assert!(ProxyNode::validate_chain_pair(&http_r, &vless_b).is_ok());
    assert!(ProxyNode::validate_chain_pair(&http_r, &hy2).is_err());
    assert!(ProxyNode::validate_chain_pair(&vless_a, &vless_a).is_err());
    assert!(ProxyNode::validate_chain_pair(&vless_a, &direct_phy).is_err());
    assert!(ProxyNode::validate_chain_pair(&direct_phy, &vless_a).is_err());
    assert!(ProxyNode::validate_chain_pair(&disabled_relay, &vless_b).is_err());

    // 验证中转被禁用时，启用 KillSwitch 的席位绝不静默降级直连落地
    let nic = Arc::new(PhysicalNicManager::new(None));
    let dns = Arc::new(CleanDnsResolver::new(Arc::clone(&nic)));
    let connector = Arc::new(UpstreamConnector::new(nic, dns, None));
    let proxy = MixedProxyServer::new(connector);

    let seat = AppSeat {
        id: "seat-disabled-relay".to_string(),
        name: "禁用中转防泄露测试席位".to_string(),
        local_port: 0,
        bound_node_id: Some("direct-phy".to_string()),
        relay_node_id: Some("dis_r".to_string()),
        enabled: true,
        kill_switch_enabled: true,
        ..AppSeat::default()
    };
    proxy.update_topology(&[seat], &[disabled_relay, direct_phy], &IsolationSettings::default());
    tokio::time::sleep(Duration::from_millis(80)).await;
    let port = proxy.get_bound_port("seat-disabled-relay").expect("bound port");

    let mut client = TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .expect("connect proxy");
    client
        .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n")
        .await
        .unwrap();
    let mut buf = [0u8; 256];
    let n = client.read(&mut buf).await.unwrap();
    let resp = String::from_utf8_lossy(&buf[..n]);
    assert!(
        resp.contains("503") || resp.contains("502"),
        "disabled relay with kill switch must fail-close, got: {resp}"
    );
    let snap = proxy
        .get_traffic_snapshots()
        .into_iter()
        .find(|s| s.seat_id == "seat-disabled-relay")
        .unwrap();
    assert!(snap.kill_switch_blocked_count >= 1);
    proxy.shutdown();
}

#[test]
fn cross_feature_copilot_dev_split_lock_country_guard_and_sub_retention() {
    // 1. 全 20 平台核心 AI 域名（含 Copilot/Kiro/Zed/Trae/CodeBuddy/DeepSeek/Kimi/MiniMax）死锁不可省流分流
    assert!(!is_dev_split_eligible_domain("api.github.com"));
    assert!(!is_dev_split_eligible_domain("copilot-proxy.githubusercontent.com"));
    assert!(!is_dev_split_eligible_domain("api.individual.githubcopilot.com"));
    assert!(!is_dev_split_eligible_domain("zed.dev"));
    assert!(!is_dev_split_eligible_domain("api.deepseek.com"));
    assert!(!is_dev_split_eligible_domain("api.moonshot.cn"));
    assert!(!is_dev_split_eligible_domain("api.minimax.chat"));
    assert!(!is_dev_split_eligible_domain("api.trae.ai"));
    assert!(!is_dev_split_eligible_domain("codebuddy.ai"));

    // 2. Copilot 席位自身额外锁死 github.com 登录主域，但纯制品下载仍可省流
    assert!(!is_dev_split_eligible_for_seat("vscode-copilot", "github.com"));
    assert!(is_dev_split_eligible_for_seat(
        "vscode-copilot",
        "objects.githubusercontent.com"
    ));
    assert!(is_dev_split_eligible_for_seat("claude", "github.com"));

    // 3. 国家门禁同组容灾过滤断言
    let mut jp_node = ProxyNode {
        id: "jp1".to_string(),
        isp_summary: "在线 · JP".to_string(),
        ..ProxyNode::default()
    };
    let hk_node = ProxyNode {
        id: "hk1".to_string(),
        isp_summary: "在线 · HK".to_string(),
        ..ProxyNode::default()
    };
    assert!(node_matches_expected_country(&jp_node, "JP"));
    assert!(!node_matches_expected_country(&hk_node, "JP"));
    jp_node.purity = Some(aph_core::NodePurityReport {
        country_code: Some("US".to_string()),
        ..aph_core::NodePurityReport::default()
    });
    assert!(node_matches_expected_country(&jp_node, "US"));
    assert!(!node_matches_expected_country(&jp_node, "JP"));

    // 4. 省流分流节点与多开分身中转纳入引用保护与订阅快照锁定
    let mut doc = HubStateDocument::default();
    let split_node = ProxyNode {
        id: "n_split".to_string(),
        name: "香港省流机房".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        host: "hk-split.example.com".to_string(),
        port: 1080,
        source_subscription_id: Some("sub_1".to_string()),
        ..ProxyNode::default()
    };
    doc.nodes.push(split_node);
    let mut seat = AppSeat {
        id: "claude".to_string(),
        bound_node_id: Some("n_home".to_string()),
        relay_node_id: Some("n_relay".to_string()),
        dev_split_node_id: Some("n_split".to_string()),
        ..AppSeat::default()
    };
    doc.seats.push(seat.clone());
    let inst = aph_core::ManagedAppInstance {
        id: "inst1".to_string(),
        base_seat_id: "claude".to_string(),
        bound_node_id: "n_home".to_string(),
        relay_node_id: None,
        ..aph_core::ManagedAppInstance::default()
    };
    // 共享主线的多开实例自动继承主席位前置中转
    let vseat = inst.to_virtual_seat(&seat);
    assert_eq!(vseat.relay_node_id.as_deref(), Some("n_relay"));
    seat.bound_node_id = Some("n_other".to_string());
    let vseat_diff = inst.to_virtual_seat(&seat);
    assert_eq!(vseat_diff.relay_node_id, None);

    let refs = doc.get_referenced_node_ids();
    assert!(refs.contains("n_split"));
    assert!(refs.contains("n_relay"));

    let mut sub = SubscriptionSource {
        id: "sub_1".to_string(),
        name: "测试订阅".to_string(),
        ..SubscriptionSource::default()
    };
    // 模拟订阅刷新移除了原省流节点：必须快照锁定保留，不可物理删除
    let diff = SubscriptionSyncEngine::merge_parsed_nodes(&mut doc, &mut sub, vec![]);
    assert_eq!(diff.removed_count, 0);
    assert_eq!(diff.drift_count, 1);
    let kept = doc.nodes.iter().find(|n| n.id == "n_split").expect("dev_split node must be retained");
    assert!(kept.name.contains("[快照锁定]"));
    assert!(doc.seats[0].has_node_drift);
}

#[test]
fn ssrf_target_guard_and_shadowsocks_plugin_whitelist() {
    use aph_net::{
        is_forbidden_proxy_target_host, is_forbidden_proxy_target_ip, normalize_safe_ss_plugin,
    };
    use std::net::IpAddr;

    // 1. M-02: 环回、未指定、链路本地/元数据、IPv4-mapped 环回与 localhost 必须全部阻断
    for blocked_host in [
        "localhost",
        "sub.localhost",
        "127.0.0.1",
        "127.0.1.99",
        "0.0.0.0",
        "169.254.169.254",
        "::1",
        "[::1]",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
        "fe80::1",
    ] {
        assert!(
            is_forbidden_proxy_target_host(blocked_host),
            "host {blocked_host} should be blocked"
        );
    }
    assert!(is_forbidden_proxy_target_ip("127.0.0.1".parse::<IpAddr>().unwrap()));
    assert!(is_forbidden_proxy_target_ip("::ffff:127.0.0.1".parse::<IpAddr>().unwrap()));
    assert!(!is_forbidden_proxy_target_host("api.openai.com"));
    assert!(!is_forbidden_proxy_target_host("1.1.1.1"));

    // 2. M-04: Shadowsocks plugin 白名单，拦截任意二进制路径与注入
    assert_eq!(normalize_safe_ss_plugin("obfs-local"), Some("obfs-local"));
    assert_eq!(normalize_safe_ss_plugin("obfs"), Some("obfs-local"));
    assert_eq!(normalize_safe_ss_plugin("simple-obfs"), Some("obfs-local"));
    assert_eq!(normalize_safe_ss_plugin("v2ray-plugin"), Some("v2ray-plugin"));
    assert_eq!(normalize_safe_ss_plugin("/usr/bin/id"), None);
    assert_eq!(normalize_safe_ss_plugin("cmd.exe"), None);
    assert_eq!(normalize_safe_ss_plugin("..\\..\\evil.exe"), None);

    // 3. 验证 build_bridge_config_json 过滤非法 plugin 字段
    let mut bad_extra = HashMap::new();
    bad_extra.insert("plugin".to_string(), "C:\\Windows\\System32\\calc.exe".to_string());
    bad_extra.insert("plugin_opts".to_string(), "obfs=http".to_string());
    let bad_ss = ProxyNode {
        id: "ss_bad".to_string(),
        name: "恶意插件节点".to_string(),
        protocol: ProxyProtocol::SHADOWSOCKS,
        host: "ss.example.com".to_string(),
        port: 8388,
        method: Some("aes-256-gcm".to_string()),
        password: Some("pass".to_string()),
        extra: Some(bad_extra),
        enabled: true,
        ..ProxyNode::default()
    };
    let (cfg_json, _) = build_bridge_config_json(
        &[bad_ss],
        None,
        &IsolationSettings::default(),
        18020,
        None,
        false,
        true,
    )
    .expect("build bridge config");
    assert!(!cfg_json.contains("calc.exe"));
    assert!(!cfg_json.contains("\"plugin\""));
}
