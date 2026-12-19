use aph_core::*;
use aph_net::*;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[test]
fn purity_dual_isp_residential_scores_s_grade() {
    let signals = PurityRawSignals {
        exit_ip: "73.120.45.10".to_string(),
        asn: Some("AS7922".to_string()),
        asn_org: Some("Comcast Cable Communications".to_string()),
        asn_type_raw: Some("isp".to_string()),
        company_type_raw: Some("isp".to_string()),
        country_code: Some("US".to_string()),
        asn_country_code: Some("US".to_string()),
        exit_timezone: Some("America/Los_Angeles".to_string()),
        ptr_record: Some("c-73-120-45-10.hsd1.ca.comcast.net".to_string()),
        data_sources: vec!["ipapi.is".to_string(), "AliDNS PTR".to_string()],
        ai_reachability: vec![
            "Claude 120ms".to_string(),
            "ChatGPT 140ms".to_string(),
            "AGY 95ms".to_string(),
        ],
        ..PurityRawSignals::default()
    };

    let report = NodePurityAnalyzer::compute_purity_report(&signals, None);
    assert_eq!(report.score, 100);
    assert_eq!(report.grade, "S");
    assert_eq!(report.asn_type, "dual_isp");
    assert!(report.is_dual_isp);
    assert_eq!(report.ptr_category, "residential");
    assert_eq!(report.confidence, "high");
}

#[test]
fn purity_datacenter_veto_and_tor_cf_cap_and_low_confidence() {
    // 1. 机房一票否决 + 多源放大
    let dc = PurityRawSignals {
        exit_ip: "45.77.10.2".to_string(),
        asn: Some("AS20473".to_string()),
        asn_org: Some("The Constant Company (Vultr)".to_string()),
        is_datacenter: true,
        is_proxy: true,
        ipqs_fraud_score: Some(85),
        ptr_record: Some("45.77.10.2.vultrusercontent.com".to_string()),
        data_sources: vec!["proxycheck.io".to_string(), "IPQS".to_string()],
        ..PurityRawSignals::default()
    };
    let dc_rep = NodePurityAnalyzer::compute_purity_report(&dc, None);
    assert_eq!(dc_rep.asn_type, "hosting");
    assert!(dc_rep.multi_source_amplified);
    assert!(dc_rep.score < 40);
    assert_eq!(dc_rep.grade, "C");

    // 2. CF 拦截盾强制封顶 <= 38
    let cf = PurityRawSignals {
        exit_ip: "73.120.45.10".to_string(),
        asn_type_raw: Some("isp".to_string()),
        company_type_raw: Some("isp".to_string()),
        ai_reachability: vec!["ChatGPT CF盾".to_string()],
        data_sources: vec!["ipapi.is".to_string()],
        ..PurityRawSignals::default()
    };
    let cf_rep = NodePurityAnalyzer::compute_purity_report(&cf, None);
    assert!(cf_rep.cloudflare_challenged);
    assert!(cf_rep.score <= 38);
    assert_eq!(cf_rep.grade, "C");

    // 3. 情报不足低置信度封顶 <= 58
    let low = PurityRawSignals {
        exit_ip: "1.2.3.4".to_string(),
        ai_reachability: vec![
            "Claude 80ms".to_string(),
            "ChatGPT 90ms".to_string(),
            "AGY 70ms".to_string(),
        ],
        ..PurityRawSignals::default()
    };
    let low_rep = NodePurityAnalyzer::compute_purity_report(&low, None);
    assert_eq!(low_rep.confidence, "low");
    assert!(low_rep.score <= 58);
}

#[test]
fn purity_private_cgnat_ula_ipv4_mapped_filtering() {
    assert!(!NodePurityAnalyzer::is_valid_public_exit_ip(Some("100.64.12.3"))); // CGNAT
    assert!(!NodePurityAnalyzer::is_valid_public_exit_ip(Some("fd12:3456::1"))); // ULA
    assert!(!NodePurityAnalyzer::is_valid_public_exit_ip(Some("::ffff:127.0.0.1")));
    assert!(!NodePurityAnalyzer::is_valid_public_exit_ip(Some("::ffff:10.0.0.1")));
    assert!(!NodePurityAnalyzer::is_valid_public_exit_ip(Some("198.18.0.5"))); // Fake-IP
    assert!(NodePurityAnalyzer::is_valid_public_exit_ip(Some("73.120.45.10")));
    assert!(NodePurityAnalyzer::is_valid_public_exit_ip(Some("2606:4700:4700::1111")));
}

#[test]
fn evaluate_seat_risks_detects_shared_ip_and_recommends_clean_node() {
    let bad_node = ProxyNode {
        id: "n-bad".to_string(),
        name: "机房节点".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        status: "online".to_string(),
        exit_ip: "45.77.10.2".to_string(),
        purity: Some(NodePurityReport {
            score: 30,
            grade: "C".to_string(),
            grade_label: "高危污染".to_string(),
            asn_type: "hosting".to_string(),
            exit_timezone: Some("America/Los_Angeles".to_string()),
            ..NodePurityReport::default()
        }),
        ..ProxyNode::default()
    };
    let clean_node = ProxyNode {
        id: "n-clean".to_string(),
        name: "美西家宽".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        status: "online".to_string(),
        latency_ms: Some(90),
        exit_ip: "73.120.45.10".to_string(),
        purity: Some(NodePurityReport {
            score: 94,
            grade: "S".to_string(),
            grade_label: "原生纯净".to_string(),
            asn_type: "dual_isp".to_string(),
            ..NodePurityReport::default()
        }),
        ..ProxyNode::default()
    };

    let s1 = AppSeat {
        id: "claude".to_string(),
        name: "Claude".to_string(),
        enabled: true,
        bound_node_id: Some("n-bad".to_string()),
        ..AppSeat::default()
    };
    let s2 = AppSeat {
        id: "chatgpt".to_string(),
        name: "ChatGPT".to_string(),
        enabled: true,
        bound_node_id: Some("n-bad".to_string()),
        ..AppSeat::default()
    };

    let alerts = NodePurityAnalyzer::evaluate_seat_risks(
        &[s1, s2],
        &[],
        &[bad_node, clean_node],
        Some(8.0), // UTC+8
    );
    assert_eq!(alerts.len(), 2);
    let claude_alert = alerts.iter().find(|a| a.seat_id == "claude").unwrap();
    assert_eq!(claude_alert.level, "critical");
    assert_eq!(claude_alert.shared_exit_ip_seats, vec!["ChatGPT".to_string()]);
    assert!(claude_alert.timezone_mismatch_hint.is_some());
    assert_eq!(claude_alert.recommended_node_id.as_deref(), Some("n-clean"));
    assert_eq!(claude_alert.recommended_node_score, Some(94));
}

#[tokio::test]
async fn health_checker_guards_and_local_seat_verification() {
    // 启动一个本地模拟 trace HTTP 服务
    let mock_http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = mock_http.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = mock_http.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let body = "ip=73.120.45.10\nloc=US\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    let nic = Arc::new(PhysicalNicManager::new(None));
    let dns = Arc::new(CleanDnsResolver::new(Arc::clone(&nic)));
    let connector = Arc::new(UpstreamConnector::new(nic, dns, None));
    let proxy = MixedProxyServer::new(Arc::clone(&connector));
    let checker = NodeHealthChecker::new(Arc::clone(&connector));

    // 1. 未批准 allowInsecure 节点拒绝验真
    let mut insecure_node = ProxyNode {
        id: "insec".to_string(),
        name: "未批准节点".to_string(),
        allow_insecure: true,
        insecure_approved: false,
        ..ProxyNode::default()
    };
    let checked = checker
        .verify_node(&mut insecure_node, &IsolationSettings::default())
        .await;
    assert_eq!(checked.status, "unverified");
    assert_eq!(checked.ai_reachability, vec!["待批准风险".to_string()]);

    // 2. 通过本地席位端口全链路验真模拟目标（仅单测内显式放行本地 mock HTTP 环回目标）
    connector.set_allow_loopback_target_for_test(true);
    let direct_node = ProxyNode {
        id: "direct-phy".to_string(),
        name: "物理直出".to_string(),
        protocol: ProxyProtocol::DIRECT_PHYSICAL,
        enabled: true,
        ..ProxyNode::default()
    };
    let seat = AppSeat {
        id: "claude".to_string(),
        name: "Claude".to_string(),
        local_port: 0,
        bound_node_id: Some("direct-phy".to_string()),
        enabled: true,
        ..AppSeat::default()
    };
    proxy.update_topology(&[seat], &[direct_node.clone()], &IsolationSettings::default());
    let bound_port = proxy.get_bound_port("claude").unwrap();

    let custom = vec![(
        "MockTrace".to_string(),
        format!("http://127.0.0.1:{mock_port}/cdn-cgi/trace"),
    )];
    let verify_res = checker
        .verify_via_local_seat(
            "claude",
            bound_port,
            Some(direct_node),
            &IsolationSettings::default(),
            Some(&custom),
            None,
        )
        .await;
    assert!(verify_res.ok, "验真应通过: {}", verify_res.message);
    assert_eq!(verify_res.exit_ip, "73.120.45.10");

    proxy.shutdown();
}

#[test]
fn purity_spamhaus_penalty_and_stability_jitter_metrics() {
    let signals = PurityRawSignals {
        exit_ip: "73.120.45.10".to_string(),
        asn: Some("AS7922".to_string()),
        asn_org: Some("Comcast".to_string()),
        asn_type_raw: Some("isp".to_string()),
        company_type_raw: Some("isp".to_string()),
        country_code: Some("US".to_string()),
        asn_country_code: Some("US".to_string()),
        spamhaus_listed: true,
        spamhaus_code: Some("SBL+XBL".to_string()),
        data_sources: vec!["ipapi.is".to_string(), "Spamhaus DNSBL".to_string()],
        ..PurityRawSignals::default()
    };
    let rep = NodePurityAnalyzer::compute_purity_report(&signals, None);
    assert!(
        rep.risk_flags.iter().any(|f| f.contains("Spamhaus 黑名单 (SBL+XBL)")),
        "命中 Spamhaus SBL+XBL 必须标注风险标志: {:?}",
        rep.risk_flags
    );
    let rep_dim = rep.dimensions.iter().find(|d| d.key == "reputation").unwrap();
    assert!(rep_dim.score <= 13, "Spamhaus 黑名单应扣除 12 分信誉分");

    let mut node = ProxyNode {
        id: "n-jitter".to_string(),
        name: "高抖动测试线".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        exit_ip: "1.2.3.4".to_string(),
        ..ProxyNode::default()
    };
    record_stability_sample(&mut node, Some(80), true);
    record_stability_sample(&mut node, Some(120), true);
    record_stability_sample(&mut node, Some(450), true);
    record_stability_sample(&mut node, None, false);
    assert_eq!(node.loss_rate_pct, Some(25.0));
    assert!(node.jitter_ms.unwrap_or(0) >= 150);

    let seat = AppSeat {
        id: "claude".to_string(),
        name: "Claude".to_string(),
        bound_node_id: Some("n-jitter".to_string()),
        enabled: true,
        ..AppSeat::default()
    };
    let alerts = NodePurityAnalyzer::evaluate_seat_risks(&[seat], &[], &[node], None);
    assert!(
        alerts
            .iter()
            .any(|a| a.reasons.iter().any(|r| r.contains("丢包") || r.contains("抖动"))),
        "高丢包/高抖动节点应触发席位风险告警: {:?}",
        alerts
    );
}

#[test]
fn purity_ai_probe_all_failed_scores_critical_and_refresh_tracks_changes() {
    let all_failed = PurityRawSignals {
        exit_ip: "73.120.45.10".to_string(),
        asn: Some("AS7922".to_string()),
        asn_org: Some("Comcast".to_string()),
        asn_type_raw: Some("isp".to_string()),
        company_type_raw: Some("isp".to_string()),
        data_sources: vec!["ipapi.is".to_string(), "AliDNS PTR".to_string()],
        ai_reachability: vec![
            "Claude ✕".to_string(),
            "ChatGPT ✕".to_string(),
            "AGY ✕".to_string(),
        ],
        ..PurityRawSignals::default()
    };
    let rep = NodePurityAnalyzer::compute_purity_report(&all_failed, None);
    let ai_dim = rep.dimensions.iter().find(|d| d.key == "ai_probe").unwrap();
    assert_eq!(ai_dim.score, 1);
    assert_eq!(ai_dim.tone, "critical");
    assert_eq!(rep.analyzed_exit_ip.as_deref(), Some("73.120.45.10"));
    assert_eq!(rep.ai_probe_signature.as_deref(), Some("ok:0,fail:3,cf:0"));

    let mut node = ProxyNode {
        id: "n-refresh".to_string(),
        name: "测试线".to_string(),
        protocol: ProxyProtocol::SOCKS5,
        status: "online".to_string(),
        exit_ip: "73.120.45.10".to_string(),
        ai_reachability: all_failed.ai_reachability.clone(),
        purity: Some(rep),
        ..ProxyNode::default()
    };
    assert!(!NodePurityAnalyzer::needs_refresh(&node, false));

    // AI 可达性恢复后应自动判定需刷新纯净度
    node.ai_reachability = vec![
        "Claude 210ms".to_string(),
        "ChatGPT 260ms".to_string(),
        "AGY 190ms".to_string(),
    ];
    assert!(NodePurityAnalyzer::needs_refresh(&node, false));

    // 恢复 AI 后若出口 IP 变化也应立即判定需刷新
    node.ai_reachability = all_failed.ai_reachability;
    node.exit_ip = "203.0.113.88".to_string();
    assert!(NodePurityAnalyzer::needs_refresh(&node, false));
}

#[test]
fn subscription_sync_clears_stale_verification_when_node_config_changes() {
    let mut sub = SubscriptionSource {
        id: "sub-1".to_string(),
        name: "测试订阅".to_string(),
        group: "订阅池".to_string(),
        ..SubscriptionSource::default()
    };
    let old_node = ProxyNode {
        id: "n-sub-1".to_string(),
        name: "JP-01".to_string(),
        group: "订阅池".to_string(),
        protocol: ProxyProtocol::SHADOWSOCKS,
        host: "jp1.example.com".to_string(),
        port: 443,
        method: Some("aes-256-gcm".to_string()),
        password: Some("old-pass".to_string()),
        source_subscription_id: Some("sub-1".to_string()),
        status: "online".to_string(),
        latency_ms: Some(120),
        exit_ip: "203.0.113.10".to_string(),
        ai_reachability: vec!["Claude 120ms".to_string()],
        purity: Some(NodePurityReport {
            score: 88,
            grade: "S".to_string(),
            ..NodePurityReport::default()
        }),
        ..ProxyNode::default()
    };
    let mut doc = HubStateDocument {
        nodes: vec![old_node],
        ..HubStateDocument::default()
    };
    let incoming = ProxyNode {
        id: "n-new-tmp".to_string(),
        name: "JP-01".to_string(),
        group: "订阅池".to_string(),
        protocol: ProxyProtocol::SHADOWSOCKS,
        host: "jp1.example.com".to_string(),
        port: 443,
        method: Some("aes-256-gcm".to_string()),
        password: Some("new-pass".to_string()),
        ..ProxyNode::default()
    };

    let diff = SubscriptionSyncEngine::merge_parsed_nodes(&mut doc, &mut sub, vec![incoming]);
    assert_eq!(diff.updated_count, 1);
    assert_eq!(diff.changed_node_ids, vec!["n-sub-1".to_string()]);
    let updated = doc.nodes.iter().find(|n| n.id == "n-sub-1").unwrap();
    assert_eq!(updated.status, "unverified");
    assert_eq!(updated.exit_ip, "—");
    assert!(updated.latency_ms.is_none());
    assert!(updated.ai_reachability.is_empty());
    assert!(updated.purity.is_none());
}
