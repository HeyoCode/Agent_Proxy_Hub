//! `aph-telemetry` 单元测试：验证定价目录、Antigravity 原生 SQLite/Protobuf 零双计不变式、
//! Claude/Codex 会话日志解析与流式 TPS 修复、外部/OAuth 配额解析、以及多时区配额与换号归零统计。

use aph_core::models::{AppSeat, HubStateDocument, SeatQuotaRule};
use aph_core::telemetry_models::{ModelPricingRule, SeatTrafficSnapshot, UsageLogEntry};
use aph_telemetry::{
    AntigravityNativeTelemetryReader, ClaudeOAuthQuotaClient, ExternalQuotaProviderService,
    ModelPricingCatalog, MultiPlatformQuotaClient, SessionLogScanner, UsageStatsService,
};
use chrono::{DateTime, FixedOffset, TimeZone};
use rusqlite::Connection;
use std::fs;
use std::sync::Arc;
use tempfile::TempDir;

fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let mut b = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn encode_varint_field(field: u32, val: u64, out: &mut Vec<u8>) {
    encode_varint(((field as u64) << 3) | 0, out);
    encode_varint(val, out);
}

fn encode_bytes_field(field: u32, data: &[u8], out: &mut Vec<u8>) {
    encode_varint(((field as u64) << 3) | 2, out);
    encode_varint(data.len() as u64, out);
    out.extend_from_slice(data);
}

#[test]
fn pricing_catalog_matches_builtin_and_custom_overrides() {
    let catalog = ModelPricingCatalog::new();
    let e = UsageLogEntry {
        model: "claude-sonnet-4-5-20260929".to_string(),
        effective_input_tokens: 1_000_000,
        output_tokens: 100_000,
        cache_read_tokens: 2_000_000,
        cache_write_tokens: 0,
        ..UsageLogEntry::default()
    };
    let (cost, saved, priced) = catalog.calculate_cost_and_savings(&e);
    assert!(priced);
    // 1M * 3.0 + 0.1M * 15.0 + 2M * 0.30 = 3.0 + 1.5 + 0.6 = 5.10
    assert!((cost.unwrap() - 5.10).abs() < 1e-6);
    // saved = 2M * (3.0 - 0.30) = 5.40
    assert!((saved - 5.40).abs() < 1e-6);

    catalog.set_custom_rules(&[ModelPricingRule {
        pattern: "claude-sonnet-4-5".to_string(),
        display_name: "My Custom Sonnet".to_string(),
        input_per_million: 1.0,
        output_per_million: 2.0,
        cache_read_per_million: 0.1,
        cache_write_per_million: 0.0,
        is_custom: true,
    }]);
    let (c2, _, priced2) = catalog.calculate_cost_and_savings(&e);
    assert!(priced2);
    // 1.0 + 0.2 + 0.2 = 1.4
    assert!((c2.unwrap() - 1.4).abs() < 1e-6);
}

#[test]
fn antigravity_protobuf_and_sqlite_reader_zero_double_count() {
    // 构造 Usage Protobuf：f2=input(1200), f3=combined_out(900), f5=cache_read(5000), f9=thinking(300), f10=output(600)
    // 验证 f3=f9+f10 零双计不变式
    let mut usage_proto = Vec::new();
    encode_varint_field(2, 1200, &mut usage_proto);
    encode_varint_field(3, 900, &mut usage_proto);
    encode_varint_field(5, 5000, &mut usage_proto);
    encode_varint_field(9, 300, &mut usage_proto);
    encode_varint_field(10, 600, &mut usage_proto);

    let decoded = AntigravityNativeTelemetryReader::decode_usage_proto(&usage_proto).unwrap();
    assert_eq!(decoded.input_tokens, 1200);
    assert_eq!(decoded.thinking_tokens, 300);
    assert_eq!(decoded.output_tokens, 600);
    assert_eq!(decoded.cache_read_tokens, 5000);
    assert_eq!(decoded.total_tokens(), 1200 + 300 + 600 + 5000);

    // 构造真实临时 SQLite DB + gen_metadata + steps
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("conv-alpha.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE gen_metadata (data BLOB);
         CREATE TABLE steps (idx INTEGER, step_type INTEGER, metadata BLOB);",
    )
    .unwrap();

    // gen_metadata: f2=step_index(7), f1=inner(f4=usage, f11=ttft(1s 200ms), f12=dur(4s 500ms), f19=model)
    let mut ttft_proto = Vec::new();
    encode_varint_field(1, 1, &mut ttft_proto);
    encode_varint_field(2, 200_000_000, &mut ttft_proto);
    let mut dur_proto = Vec::new();
    encode_varint_field(1, 4, &mut dur_proto);
    encode_varint_field(2, 500_000_000, &mut dur_proto);

    let mut inner = Vec::new();
    encode_bytes_field(4, &usage_proto, &mut inner);
    encode_bytes_field(11, &ttft_proto, &mut inner);
    encode_bytes_field(12, &dur_proto, &mut inner);
    encode_bytes_field(19, b"gemini-4-carbon", &mut inner);

    let mut gen_blob = Vec::new();
    encode_bytes_field(1, &inner, &mut gen_blob);
    encode_varint_field(2, 7, &mut gen_blob);

    // step metadata: f1=timestamp(1760000000s)
    let mut ts_proto = Vec::new();
    encode_varint_field(1, 1_760_000_000, &mut ts_proto);
    let mut step_blob = Vec::new();
    encode_bytes_field(1, &ts_proto, &mut step_blob);

    conn.execute("INSERT INTO gen_metadata(data) VALUES (?1)", [&gen_blob])
        .unwrap();
    conn.execute(
        "INSERT INTO steps(idx, step_type, metadata) VALUES (7, 15, ?1)",
        [&step_blob],
    )
    .unwrap();
    drop(conn);

    let entries = AntigravityNativeTelemetryReader::read_conversation_db(
        &db_path,
        "conv-alpha",
        Some("F:\\demo\\repo"),
    );
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].model, "gemini-4-carbon");
    assert_eq!(entries[0].effective_input_tokens, 1200);
    assert_eq!(entries[0].output_tokens, 900); // output 600 + thinking 300
    assert_eq!(entries[0].cache_read_tokens, 5000);
    assert_eq!(entries[0].first_token_seconds, Some(1.2));
    assert_eq!(entries[0].duration_seconds, 4.5);
    assert_eq!(entries[0].workspace.as_deref(), Some("F:\\demo\\repo"));
}

#[test]
fn claude_streaming_tps_dedup_and_codex_rate_limit_scanning() {
    let tmp = TempDir::new().unwrap();
    let claude_dir = tmp.path().join(".claude").join("projects").join("demo");
    fs::create_dir_all(&claude_dir).unwrap();
    let claude_log = claude_dir.join("sess1.jsonl");
    // 同一 message.id 流式吐出 2 条切片，耗时应按起点 t=0 到终态 t=10s 计算，而不是片间 0.1s
    fs::write(
        &claude_log,
        concat!(
            "{\"timestamp\":\"2026-11-30T10:00:00+08:00\",\"cwd\":\"F:/repo\",\"type\":\"user\"}\n",
            "{\"timestamp\":\"2026-11-30T10:00:09.9+08:00\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":500,\"cache_read_input_tokens\":1000,\"output_tokens\":200}}}\n",
            "{\"timestamp\":\"2026-11-30T10:00:10.0+08:00\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":500,\"cache_read_input_tokens\":1000,\"output_tokens\":500},\"content\":[{\"type\":\"tool_use\",\"name\":\"read_file\"}]}}\n"
        ),
    )
    .unwrap();

    let codex_dir = tmp.path().join(".codex").join("sessions");
    fs::create_dir_all(&codex_dir).unwrap();
    let codex_log = codex_dir.join("cx1.jsonl");
    fs::write(
        &codex_log,
        concat!(
            "{\"timestamp\":\"2026-11-30T10:05:00+08:00\",\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5-codex\",\"cwd\":\"F:/repo\"}}\n",
            "{\"timestamp\":\"2026-11-30T10:05:05+08:00\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"rate_limits\":{\"plan_type\":\"pro\",\"primary\":{\"used_percent\":42.5,\"window_minutes\":300,\"resets_at\":1800000000}},\"info\":{\"total_token_usage\":{\"total_tokens\":1500},\"last_token_usage\":{\"input_tokens\":1200,\"cached_input_tokens\":800,\"output_tokens\":300}}}}\n",
            "{\"timestamp\":\"2026-11-30T10:05:06+08:00\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"total_tokens\":1500},\"last_token_usage\":{\"input_tokens\":1200,\"cached_input_tokens\":800,\"output_tokens\":300}}}}\n"
        ),
    )
    .unwrap();

    let scanner = SessionLogScanner::new(Some(tmp.path().to_path_buf()));
    let (entries, info) = scanner.scan_incremental();
    assert_eq!(info.scanned_files, 2);
    assert_eq!(entries.len(), 2);

    let claude = entries.iter().find(|e| e.app_name == "Claude Code").unwrap();
    assert_eq!(claude.output_tokens, 500);
    assert!((claude.duration_seconds - 10.0).abs() < 0.2);
    assert!((claude.tokens_per_second.unwrap() - 50.0).abs() < 0.2);

    let codex = entries.iter().find(|e| e.app_name == "Codex").unwrap();
    assert_eq!(codex.effective_input_tokens, 400); // 1200 - 800
    assert_eq!(codex.cache_read_tokens, 800);
    assert_eq!(codex.output_tokens, 300);

    let rls = scanner.get_latest_codex_rate_limits();
    let rl = rls.get("codex").unwrap();
    assert_eq!(rl.plan_type.as_deref(), Some("pro"));
    assert_eq!(rl.primary_used_percent, Some(42.5));

    // 会话审计检查工具提取
    let pricing = ModelPricingCatalog::new();
    let audit = scanner
        .build_conversation_audit("claude:sess1", &pricing)
        .unwrap();
    assert_eq!(audit.total_turns, 1);
    assert_eq!(audit.tool_breakdown.len(), 1);
    assert_eq!(audit.tool_breakdown[0].tool_name, "read_file");
}

#[test]
fn external_and_oauth_quota_parsers_handle_noise_and_fractions() {
    let now = FixedOffset::east_opt(8 * 3600)
        .unwrap()
        .with_ymd_and_hms(2026, 11, 30, 12, 0, 0)
        .unwrap();

    // 含 [INFO] 日志噪点 + utilization 小数 0.42
    let noisy_json = "[INFO] probing quota...\n{\"plan\":\"pro\",\"five_hour\":{\"utilization\":0.42,\"resets_at\":\"2026-11-30T15:00:00+08:00\"}}";
    let ext = ExternalQuotaProviderService::parse_external_quota_json(noisy_json, "agy", now, 65, 85)
        .unwrap();
    assert_eq!(ext.plan_badge.as_deref(), Some("PRO"));
    assert_eq!(ext.windows.len(), 1);
    assert_eq!(ext.windows[0].used_percent, Some(42.0));

    let claude_json = "{\"five_hour\":{\"utilization\":72.5,\"resets_at\":\"2026-11-30T14:30:00+08:00\"}}";
    let claude = ClaudeOAuthQuotaClient::parse_claude_oauth_usage_json(claude_json, now, 65, 85).unwrap();
    assert_eq!(claude.windows[0].tone, "warn");
    assert_eq!(claude.windows[0].used_percent, Some(72.5));

    let copilot_json = "{\"copilot_plan\":\"pro\",\"quota_snapshots\":{\"premium_interactions\":{\"percent_remaining\":12.5}}}";
    let copilot = MultiPlatformQuotaClient::parse_copilot_quota_json(copilot_json, now, 65, 85).unwrap();
    assert_eq!(copilot.windows[0].used_percent, Some(87.5));
    assert_eq!(copilot.windows[0].tone, "critical");

    let cursor_json = "{\"gpt-4\":{\"numRequests\":150,\"maxRequestUsage\":500}}";
    let cursor = MultiPlatformQuotaClient::parse_cursor_usage_json(cursor_json, now, 65, 85).unwrap();
    assert_eq!(cursor.windows[0].used_percent, Some(30.0));

    let codex_json = r#"{
        "plan_type": "plus",
        "rate_limit": {
            "primary_window": { "used_percent": 22, "limit_window_seconds": 18000, "reset_after_seconds": 7200 },
            "secondary_window": { "used_percent": 39, "limit_window_seconds": 604800, "reset_after_seconds": 345600 }
        },
        "code_review_rate_limit": {
            "primary_window": { "used_percent": 6, "limit_window_seconds": 604800 }
        }
    }"#;
    let codex = MultiPlatformQuotaClient::parse_codex_wham_usage_json(codex_json, now, 65, 85).unwrap();
    assert_eq!(codex.plan_badge.as_deref(), Some("PLUS"));
    assert_eq!(codex.windows.len(), 2);
    assert_eq!(codex.windows[0].used_percent, Some(22.0));
    assert_eq!(codex.windows[0].used_display, "余 78%");
    assert_eq!(codex.windows[1].used_percent, Some(39.0));
    assert_eq!(codex.windows[1].used_display, "余 61%");
    assert_eq!(codex.credits_badge.as_deref(), Some("Code Review 94%"));
}

#[test]
fn quota_overview_respects_timezone_offset_reset_since_and_disabled_seat_green_light() {
    let tmp = TempDir::new().unwrap();
    let scanner = Arc::new(SessionLogScanner::new(Some(tmp.path().to_path_buf())));
    let pricing = Arc::new(ModelPricingCatalog::new());
    let stats = UsageStatsService::new(scanner, pricing);

    // 验证 UTC-5 时区偏移不会被系统本机时区篡改
    let tz_minus5 = FixedOffset::west_opt(5 * 3600).unwrap();
    let now = tz_minus5.with_ymd_and_hms(2026, 11, 30, 14, 0, 0).unwrap();
    let reset_since = tz_minus5.with_ymd_and_hms(2026, 11, 30, 12, 0, 0).unwrap();

    let mut doc = HubStateDocument::default();
    doc.seats = vec![
        AppSeat {
            id: "chatgpt".to_string(),
            name: "ChatGPT".to_string(),
            local_port: 17892,
            enabled: false, // 已暂停接管 -> 严禁亮绿灯！
            ..AppSeat::default()
        },
        AppSeat {
            id: "claude".to_string(),
            name: "Claude Code".to_string(),
            local_port: 17891,
            enabled: true,
            ..AppSeat::default()
        },
    ];
    doc.quota_settings.seat_rules.insert(
        "claude".to_string(),
        SeatQuotaRule {
            billing_mode: "auto".to_string(),
            reset_since: Some(reset_since),
            ..SeatQuotaRule::default()
        },
    );

    let entries = vec![
        // 换号归零前的旧日志（应被计入 latestContext，但被排除出 reset_since 后统计）
        UsageLogEntry {
            id: "c1".to_string(),
            timestamp: DateTime::parse_from_rfc3339("2026-11-30T10:00:00-05:00").unwrap(),
            app_name: "Claude Code".to_string(),
            model: "claude-sonnet-4-5".to_string(),
            effective_input_tokens: 10_000,
            output_tokens: 500,
            ..UsageLogEntry::default()
        },
        // 换号归零后的新日志
        UsageLogEntry {
            id: "c2".to_string(),
            timestamp: DateTime::parse_from_rfc3339("2026-11-30T13:00:00-05:00").unwrap(),
            app_name: "Claude Code".to_string(),
            model: "claude-sonnet-4-5".to_string(),
            effective_input_tokens: 2_000,
            output_tokens: 300,
            ..UsageLogEntry::default()
        },
    ];

    let snaps = vec![SeatTrafficSnapshot {
        seat_id: "chatgpt".to_string(),
        app_name: "ChatGPT".to_string(),
        local_port: 17892,
        active_connections: 0,
        ..SeatTrafficSnapshot::default()
    }];

    let overview = stats.build_quota_overview(&doc, &snaps, None, Some(now), Some(&entries), None, None);

    // ChatGPT 已暂停且无在途连接，不能出现在活跃绿灯列表中
    assert!(overview.active_agents.iter().all(|a| a.seat_id != "chatgpt"));
    let claude_card = overview
        .active_agents
        .iter()
        .find(|a| a.seat_id == "claude")
        .unwrap();
    assert!(claude_card.is_running);
    // 仅统计 12:00 之后的 c2 (2000 + 300 = 2300)
    assert_eq!(claude_card.today_tokens, 2300);
    assert_eq!(claude_card.today_requests, 1);
    // 最新上下文取最新轮次 c2 (2000)
    assert_eq!(claude_card.latest_context_tokens, 2000);
}

#[test]
fn session_log_scanner_incremental_offset_append_and_truncate_rescan() {
    use std::io::Write;

    let tmp = TempDir::new().unwrap();
    let claude_dir = tmp.path().join(".claude").join("projects").join("demo-proj");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let log_file = claude_dir.join("sess-inc.jsonl");

    let line1 = r#"{"timestamp":"2026-12-19T10:00:00Z","cwd":"F:/repo","message":{"id":"msg_1","model":"claude-sonnet-4-5","usage":{"input_tokens":1000,"output_tokens":200,"cache_read_input_tokens":500,"cache_creation_input_tokens":0}}}"#;
    std::fs::write(&log_file, format!("{line1}\n")).unwrap();

    let scanner = SessionLogScanner::new(Some(tmp.path().to_path_buf()));
    let (e1, _, changed1) = scanner.scan_incremental_with_change_flag();
    assert!(changed1);
    assert_eq!(e1.len(), 1);
    assert_eq!(e1[0].output_tokens, 200);

    // 1. 追加流式更新（同 msg_1 终态更大）+ 新回合 msg_2（触发字节偏移增量续读）
    let line2 = r#"{"timestamp":"2026-12-19T10:00:05Z","message":{"id":"msg_1","model":"claude-sonnet-4-5","usage":{"input_tokens":1000,"output_tokens":450,"cache_read_input_tokens":500,"cache_creation_input_tokens":0}}}"#;
    let line3 = r#"{"timestamp":"2026-12-19T10:01:00Z","message":{"id":"msg_2","model":"claude-sonnet-4-5","usage":{"input_tokens":2000,"output_tokens":300,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#;
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&log_file).unwrap();
        writeln!(f, "{line2}").unwrap();
        writeln!(f, "{line3}").unwrap();
    }

    let (e2, _, changed2) = scanner.scan_incremental_with_change_flag();
    assert!(changed2);
    assert_eq!(e2.len(), 2);
    let m1 = e2.iter().find(|e| e.id.ends_with("msg_1")).unwrap();
    let m2 = e2.iter().find(|e| e.id.ends_with("msg_2")).unwrap();
    assert_eq!(m1.output_tokens, 450);
    assert_eq!(m2.output_tokens, 300);

    // 与冷启动全量重扫完全一致
    let fresh_entries = SessionLogScanner::parse_claude_session(&log_file);
    assert_eq!(fresh_entries.len(), 2);
    assert_eq!(
        fresh_entries.iter().map(|e| e.total_tokens()).sum::<i64>(),
        e2.iter().map(|e| e.total_tokens()).sum::<i64>()
    );

    // 2. 截断重写为更短文件（不同头部指纹），必须自动回退全量重扫
    let line_reset = r#"{"timestamp":"2026-12-19T11:00:00Z","cwd":"F:/repo2","message":{"id":"msg_reset","model":"claude-sonnet-4-5","usage":{"input_tokens":300,"output_tokens":80,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#;
    std::fs::write(&log_file, format!("{line_reset}\n")).unwrap();
    let (e3, _, changed3) = scanner.scan_incremental_with_change_flag();
    assert!(changed3);
    assert_eq!(e3.len(), 1);
    assert!(e3[0].id.ends_with("msg_reset"));
    assert_eq!(e3[0].output_tokens, 80);
}
