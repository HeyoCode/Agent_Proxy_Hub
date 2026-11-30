//! Antigravity 原生只读 SQLite / Protobuf 遥测读取器：
//! - 使用 `rusqlite` 只读无锁标志（`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`）并设置 1500ms busy_timeout
//! - 零外部依赖二进制 Protobuf Wire 解码器，严格遵守 `f3 = f9(thinking) + f10(output)` 零双计不变式
//! - 结合 `.db` 与 `.db-wal` 复合指纹支持实时 WAL 增量变更检测

use aph_core::telemetry_models::UsageLogEntry;
use chrono::{DateTime, FixedOffset, Local, TimeZone, Utc};
use rusqlite::{Connection, OpenFlags};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_POSITIVE_I64: u64 = i64::MAX as u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntigravityProtoUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub thinking_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
}

impl AntigravityProtoUsage {
    pub fn total_tokens(&self) -> i64 {
        self.input_tokens
            + self.output_tokens
            + self.thinking_tokens
            + self.cache_read_tokens
            + self.cache_write_tokens
    }
}

#[derive(Debug, Clone)]
pub struct AntigravityStepMeta {
    pub timestamp: Option<DateTime<FixedOffset>>,
    pub usage: Option<AntigravityProtoUsage>,
}

#[derive(Debug, Clone)]
pub struct AntigravityGenMeta {
    pub step_indices: Vec<i32>,
    pub response_model: Option<String>,
    pub usage: Option<AntigravityProtoUsage>,
    pub first_token_seconds: Option<f64>,
    pub duration_seconds: Option<f64>,
}

/// Antigravity 原生只读 SQLite 与 Protobuf 遥测读取器
pub struct AntigravityNativeTelemetryReader;

impl AntigravityNativeTelemetryReader {
    /// 获取 `.db` + `.db-wal` 复合指纹（最大修改时间纳秒戳 + 总字节数）
    pub fn get_wal_composite_fingerprint(db_path: &Path) -> (i64, u64) {
        let Ok(db_meta) = fs::metadata(db_path) else {
            return (0, 0);
        };
        let mut max_write = system_time_to_nanos(db_meta.modified().ok());
        let mut total_len = db_meta.len();

        let mut wal_os = db_path.as_os_str().to_os_string();
        wal_os.push("-wal");
        let wal_path = Path::new(&wal_os);
        if let Ok(wal_meta) = fs::metadata(wal_path) {
            let wal_write = system_time_to_nanos(wal_meta.modified().ok());
            if wal_write > max_write {
                max_write = wal_write;
            }
            total_len = total_len.saturating_add(wal_meta.len());
        }
        (max_write, total_len)
    }

    /// 零锁只读扫描单个 Antigravity `conversations/{id}.db`，提取 `step_type = 15 (PLANNER_RESPONSE)` 精确 Token 与耗时
    pub fn read_conversation_db(
        db_path: &Path,
        conversation_tag: &str,
        workspace_hint: Option<&str>,
    ) -> Vec<UsageLogEntry> {
        let mut results = Vec::new();
        if !db_path.is_file() {
            return results;
        }

        let Ok(conn) = open_read_only_sqlite(db_path) else {
            return results;
        };

        // 1. 读取 gen_metadata（含 response_model、TTFT、streaming_duration 与精确 usage）
        let mut gen_by_step: HashMap<i32, AntigravityGenMeta> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT data FROM gen_metadata") {
            if let Ok(rows) = stmt.query_map([], |row| row.get::<_, Vec<u8>>(0)) {
                for blob in rows.flatten() {
                    if !blob.is_empty() && blob.len() <= 16 * 1024 * 1024 {
                        let gm = Self::decode_gen_metadata(&blob);
                        for &idx in &gm.step_indices {
                            gen_by_step.insert(idx, gm.clone());
                        }
                    }
                }
            }
        }

        // 2. 读取 steps WHERE step_type = 15 (PLANNER_RESPONSE)
        let fallback_ts = fs::metadata(db_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .map(|st| {
                let dt: DateTime<Utc> = st.into();
                dt.with_timezone(&Local).fixed_offset()
            })
            .unwrap_or_else(|| Local::now().fixed_offset());

        let conv_id = format!("agy:{conversation_tag}");
        if let Ok(mut stmt) =
            conn.prepare("SELECT idx, metadata FROM steps WHERE step_type = 15 ORDER BY idx ASC")
        {
            if let Ok(rows) = stmt.query_map([], |row| {
                let idx: i64 = row.get(0)?;
                let meta: Option<Vec<u8>> = row.get(1)?;
                Ok((idx as i32, meta))
            }) {
                for row in rows.flatten() {
                    let (step_idx, meta_blob) = row;
                    let step_meta = match meta_blob.as_deref() {
                        Some(b) if !b.is_empty() && b.len() <= 16 * 1024 * 1024 => {
                            Self::decode_step_metadata(b)
                        }
                        _ => AntigravityStepMeta {
                            timestamp: None,
                            usage: None,
                        },
                    };
                    let gen_meta = gen_by_step.get(&step_idx);
                    let usage = gen_meta
                        .and_then(|g| g.usage.as_ref())
                        .or(step_meta.usage.as_ref());
                    let Some(usage) = usage else {
                        continue;
                    };
                    if usage.total_tokens() <= 0 {
                        continue;
                    }

                    let ts = step_meta.timestamp.unwrap_or(fallback_ts);
                    let model = gen_meta
                        .and_then(|g| g.response_model.as_deref())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("antigravity-sqlite")
                        .to_string();

                    // 合并 Output + Thinking 作为总输出（与主计费口径对齐，同时不双计）
                    let total_out = usage.output_tokens + usage.thinking_tokens;
                    results.push(UsageLogEntry {
                        id: format!("agy-db:{conversation_tag}:step:{step_idx}"),
                        timestamp: ts,
                        app_name: "Antigravity".to_string(),
                        source: "AGY SQLite (只读)".to_string(),
                        model,
                        effective_input_tokens: usage.input_tokens,
                        output_tokens: total_out,
                        cache_read_tokens: usage.cache_read_tokens,
                        cache_write_tokens: usage.cache_write_tokens,
                        duration_seconds: gen_meta.and_then(|g| g.duration_seconds).unwrap_or(0.0),
                        first_token_seconds: gen_meta.and_then(|g| g.first_token_seconds),
                        tokens_per_second: None,
                        cost_usd: None,
                        cache_saved_usd: 0.0,
                        is_priced: false,
                        workspace: workspace_hint.map(|s| s.to_string()),
                        conversation_id: Some(conv_id.clone()),
                    });
                }
            }
        }

        results
    }

    /// 只读读取 `conversation_summaries.db` 建立 `conversation_id(lowercase) -> workspace` 映射
    pub fn read_workspace_summary_map(antigravity_root_dir: &Path) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let summary_db = antigravity_root_dir.join("conversation_summaries.db");
        if !summary_db.is_file() {
            return map;
        }
        let Ok(conn) = open_read_only_sqlite(&summary_db) else {
            return map;
        };
        if let Ok(mut stmt) =
            conn.prepare("SELECT conversation_id, workspace_uris FROM conversation_summaries")
        {
            if let Ok(rows) = stmt.query_map([], |row| {
                let cid: Option<String> = row.get(0)?;
                let uri_raw: Option<String> = row.get(1)?;
                Ok((cid, uri_raw))
            }) {
                for (cid, uri_raw) in rows.flatten() {
                    let (Some(cid), Some(uri_raw)) = (cid, uri_raw) else {
                        continue;
                    };
                    if cid.trim().is_empty() || uri_raw.trim().is_empty() {
                        continue;
                    }
                    let cleaned = extract_first_workspace_path(&uri_raw);
                    if !cleaned.is_empty() {
                        map.insert(cid.trim().to_ascii_lowercase(), cleaned);
                    }
                }
            }
        }
        map
    }

    /// 发现 Swarm 多代理成员记录（`brain/*/.system_generated/swarm/members.json`）以识别子代理会话 ID
    pub fn discover_swarm_worker_conversation_ids(brain_dir: &Path) -> HashSet<String> {
        let mut ids = HashSet::new();
        let Ok(rd) = fs::read_dir(brain_dir) else {
            return ids;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let members_file = path
                .join(".system_generated")
                .join("swarm")
                .join("members.json");
            let Ok(text) = fs::read_to_string(&members_file) else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            let arr = if let Some(a) = val.as_array() {
                Some(a)
            } else {
                val.get("members").and_then(|m| m.as_array())
            };
            if let Some(items) = arr {
                for item in items {
                    if let Some(cid) = item.get("conversationId").and_then(|v| v.as_str()) {
                        let t = cid.trim();
                        if !t.is_empty() {
                            ids.insert(t.to_ascii_lowercase());
                        }
                    }
                }
            }
        }
        ids
    }

    // ==================== 零依赖 Protobuf Wire 解码器 ====================

    /// 解码 Usage Protobuf 消息，严格执行 `f3 = f9 (thinking) + f10 (output)` 零双计不变式
    pub fn decode_usage_proto(buf: &[u8]) -> Option<AntigravityProtoUsage> {
        if buf.is_empty() {
            return None;
        }
        let mut saw_any = false;
        let mut input = 0i64;
        let mut cache_write = 0i64;
        let mut cache_read = 0i64;
        let mut thinking = 0i64;
        let mut raw_combined_out: Option<i64> = None;
        let mut resp_out: Option<i64> = None;

        let mut offset = 0usize;
        while let Some((fn_num, wt, varint, _)) = try_read_field(buf, &mut offset) {
            if wt != 0 {
                continue;
            }
            let val = safe_token_count(varint);
            match fn_num {
                2 => {
                    saw_any = true;
                    input = val;
                }
                3 => {
                    saw_any = true;
                    raw_combined_out = Some(val);
                }
                4 => {
                    saw_any = true;
                    cache_write = val;
                }
                5 => {
                    saw_any = true;
                    cache_read = val;
                }
                9 => {
                    saw_any = true;
                    thinking = val;
                }
                10 => {
                    saw_any = true;
                    resp_out = Some(val);
                }
                _ => {}
            }
        }

        if !saw_any {
            return None;
        }
        let output = resp_out.unwrap_or_else(|| (raw_combined_out.unwrap_or(0) - thinking).max(0));
        Some(AntigravityProtoUsage {
            input_tokens: input,
            output_tokens: output,
            thinking_tokens: thinking,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
        })
    }

    /// 解码 `steps.metadata` Protobuf
    pub fn decode_step_metadata(buf: &[u8]) -> AntigravityStepMeta {
        let mut timestamp = None;
        let mut usage = None;
        let mut offset = 0usize;
        while let Some((fn_num, wt, _, bytes)) = try_read_field(buf, &mut offset) {
            if wt != 2 {
                continue;
            }
            if fn_num == 1 && timestamp.is_none() {
                timestamp = decode_proto_timestamp(bytes);
            } else if fn_num == 9 && usage.is_none() {
                usage = Self::decode_usage_proto(bytes);
            }
        }
        AntigravityStepMeta { timestamp, usage }
    }

    /// 解码 `gen_metadata.data` Protobuf
    pub fn decode_gen_metadata(buf: &[u8]) -> AntigravityGenMeta {
        let mut steps = Vec::new();
        let mut resp_model = None;
        let mut usage = None;
        let mut ttft_sec = None;
        let mut dur_sec = None;

        let mut offset = 0usize;
        while let Some((fn_num, wt, varint, bytes)) = try_read_field(buf, &mut offset) {
            if fn_num == 2 && wt == 0 && varint <= i32::MAX as u64 {
                steps.push(varint as i32);
            } else if fn_num == 2 && wt == 2 {
                let mut p = 0usize;
                while let Some(v) = try_read_varint(bytes, &mut p) {
                    if v <= i32::MAX as u64 {
                        steps.push(v as i32);
                    }
                }
            } else if fn_num == 1 && wt == 2 {
                let mut inner_off = 0usize;
                while let Some((ifn, iwt, _, ibytes)) = try_read_field(bytes, &mut inner_off) {
                    if iwt != 2 {
                        continue;
                    }
                    match ifn {
                        4 if usage.is_none() => usage = Self::decode_usage_proto(ibytes),
                        11 if ttft_sec.is_none() => ttft_sec = decode_proto_duration_sec(ibytes),
                        12 if dur_sec.is_none() => dur_sec = decode_proto_duration_sec(ibytes),
                        19 => {
                            let s = String::from_utf8_lossy(ibytes).trim().to_string();
                            if !s.is_empty() {
                                resp_model = Some(s);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        AntigravityGenMeta {
            step_indices: steps,
            response_model: resp_model,
            usage,
            first_token_seconds: ttft_sec,
            duration_seconds: dur_sec,
        }
    }
}

pub(crate) fn open_read_only_sqlite(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let _ = conn.busy_timeout(Duration::from_millis(1500));
    Ok(conn)
}

fn system_time_to_nanos(st: Option<SystemTime>) -> i64 {
    st.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

fn extract_first_workspace_path(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.starts_with('[') && s.ends_with(']') {
        if let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(&s) {
            for item in arr {
                if let Some(st) = item.as_str() {
                    if !st.trim().is_empty() {
                        s = st.to_string();
                        break;
                    }
                }
            }
        }
    }
    if s.len() >= 8 && s[..8].eq_ignore_ascii_case("file:///") {
        let rest = if cfg!(windows) { &s[8..] } else { &s[7..] };
        s = percent_decode_utf8(rest);
        if cfg!(windows) {
            s = s.replace('/', "\\");
        }
    }
    s.trim().to_string()
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h1), Some(h2)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_proto_timestamp(buf: &[u8]) -> Option<DateTime<FixedOffset>> {
    let mut seconds = 0i64;
    let mut nanos = 0u32;
    let mut off = 0usize;
    while let Some((fn_num, wt, v, _)) = try_read_field(buf, &mut off) {
        if wt != 0 {
            continue;
        }
        if fn_num == 1 && v <= MAX_POSITIVE_I64 {
            seconds = v as i64;
        } else if fn_num == 2 && v < 1_000_000_000 {
            nanos = v as u32;
        }
    }
    if seconds <= 1_000_000_000 || seconds > 4_102_444_800 {
        return None;
    }
    Utc.timestamp_opt(seconds, nanos)
        .single()
        .map(|dt| dt.with_timezone(&Local).fixed_offset())
}

fn decode_proto_duration_sec(buf: &[u8]) -> Option<f64> {
    let mut seconds = 0i64;
    let mut nanos = 0i64;
    let mut off = 0usize;
    while let Some((fn_num, wt, v, _)) = try_read_field(buf, &mut off) {
        if wt != 0 {
            continue;
        }
        if fn_num == 1 && v <= 86400 {
            seconds = v as i64;
        } else if fn_num == 2 && v < 1_000_000_000 {
            nanos = v as i64;
        }
    }
    let total = seconds as f64 + nanos as f64 / 1_000_000_000.0;
    if total > 0.0 {
        Some((total * 100.0).round() / 100.0)
    } else {
        None
    }
}

fn safe_token_count(val: u64) -> i64 {
    if val > MAX_POSITIVE_I64 {
        0
    } else {
        val as i64
    }
}

fn try_read_varint(buf: &[u8], offset: &mut usize) -> Option<u64> {
    if *offset >= buf.len() {
        return None;
    }
    let mut result = 0u64;
    for i in 0..10 {
        if *offset >= buf.len() {
            return None;
        }
        let b = buf[*offset];
        *offset += 1;
        if i == 9 {
            if b > 0x01 {
                return None;
            }
            result |= (b as u64) << 63;
            return Some(result);
        }
        result |= ((b & 0x7F) as u64) << (i * 7);
        if (b & 0x80) == 0 {
            return Some(result);
        }
    }
    None
}

fn try_read_field<'a>(
    buf: &'a [u8],
    offset: &mut usize,
) -> Option<(u32, u8, u64, &'a [u8])> {
    let tag = try_read_varint(buf, offset)?;
    let fn64 = tag >> 3;
    let wire_type = (tag & 0x07) as u8;
    if fn64 == 0 || fn64 > u32::MAX as u64 {
        return None;
    }
    let field_number = fn64 as u32;
    match wire_type {
        0 => {
            let v = try_read_varint(buf, offset)?;
            Some((field_number, wire_type, v, &[]))
        }
        1 => {
            if *offset + 8 > buf.len() {
                return None;
            }
            *offset += 8;
            Some((field_number, wire_type, 0, &[]))
        }
        2 => {
            let len64 = try_read_varint(buf, offset)?;
            if len64 > (buf.len() - *offset) as u64 {
                return None;
            }
            let len = len64 as usize;
            let slice = &buf[*offset..*offset + len];
            *offset += len;
            Some((field_number, wire_type, 0, slice))
        }
        5 => {
            if *offset + 4 > buf.len() {
                return None;
            }
            *offset += 4;
            Some((field_number, wire_type, 0, &[]))
        }
        _ => None,
    }
}
