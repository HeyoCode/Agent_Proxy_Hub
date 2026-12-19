//! 本地 AI 工具会话日志增量扫描器（免 MITM 解密、零正文读取）：
//! - 仅提取时间戳、模型名称、去重 ID 与 Token 计数字段，绝不读取提示词/代码正文
//! - 支持 Antigravity Desktop + CLI + SQLite 补全去重、Claude Code 流式终态去重与精确 TPS、
//!   OpenAI Codex token_count 累计去重 + 原生 rate_limits 快照 + 多开实例目录扫描

use crate::native_reader::AntigravityNativeTelemetryReader;
use crate::pricing::ModelPricingCatalog;
use aph_core::models::ManagedAppInstance;
use aph_core::telemetry_models::{
    CodexRateLimitSnapshot, ConversationAuditReport, ConversationTurnAudit, SyncStatsResult,
    ToolUsageItem, UsageLogEntry,
};
use chrono::{DateTime, FixedOffset, Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default)]
struct IncrementalParseState {
    scanned_offset: u64,
    line_count: usize,
    head_fingerprint: u64,
    detected_workspace: Option<String>,
    codex_current_model: String,
    codex_last_cumulative_total: i64,
    codex_turn_start_time: Option<DateTime<FixedOffset>>,
    claude_prev_time: Option<DateTime<FixedOffset>>,
    claude_last_msg_id: Option<String>,
}

#[derive(Debug, Clone)]
struct CachedFileResult {
    last_write_nanos: i64,
    length: u64,
    entries: Vec<UsageLogEntry>,
    latest_rate_limit: Option<CodexRateLimitSnapshot>,
    inc: IncrementalParseState,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedScanCacheDoc {
    version: i32,
    files: HashMap<String, PersistedFileCacheItem>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedFileCacheItem {
    last_write_utc_nanos: i64,
    length: u64,
    entries: Vec<UsageLogEntry>,
    latest_rate_limit: Option<CodexRateLimitSnapshot>,
    #[serde(default)]
    scanned_offset: u64,
    #[serde(default)]
    line_count: usize,
    #[serde(default)]
    head_fingerprint: u64,
}

struct ScannerInner {
    extra_codex_dirs: HashMap<String, PathBuf>,
    file_cache: HashMap<String, CachedFileResult>,
    conversation_file_map: HashMap<String, PathBuf>,
    latest_rate_limits: HashMap<String, CodexRateLimitSnapshot>,
    last_entry_count: i32,
    last_file_count: i32,
    last_disk_cache_save: Option<Instant>,
}

/// 本地 AI 会话日志增量扫描器
pub struct SessionLogScanner {
    antigravity_root_dir: PathBuf,
    antigravity_brain_dir: PathBuf,
    antigravity_conversations_dir: PathBuf,
    antigravity_cli_brain_dir: PathBuf,
    claude_projects_dir: PathBuf,
    codex_sessions_dir: PathBuf,
    disk_cache_path: PathBuf,
    inner: Mutex<ScannerInner>,
}

impl SessionLogScanner {
    pub fn new(user_home_override: Option<PathBuf>) -> Self {
        let home = user_home_override
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));

        let antigravity_root_dir = home.join(".gemini").join("antigravity");
        let antigravity_brain_dir = antigravity_root_dir.join("brain");
        let antigravity_conversations_dir = antigravity_root_dir.join("conversations");
        let antigravity_cli_brain_dir = home.join(".gemini").join("antigravity-cli").join("brain");
        let claude_projects_dir = home.join(".claude").join("projects");
        let codex_sessions_dir = home.join(".codex").join("sessions");
        let disk_cache_path = home
            .join(".agent-proxy-hub")
            .join("cache")
            .join("scan-cache-v1.json");

        let mut file_cache = HashMap::new();
        load_persisted_cache(&disk_cache_path, &mut file_cache);

        Self {
            antigravity_root_dir,
            antigravity_brain_dir,
            antigravity_conversations_dir,
            antigravity_cli_brain_dir,
            claude_projects_dir,
            codex_sessions_dir,
            disk_cache_path,
            inner: Mutex::new(ScannerInner {
                extra_codex_dirs: HashMap::new(),
                file_cache,
                conversation_file_map: HashMap::new(),
                latest_rate_limits: HashMap::new(),
                last_entry_count: -1,
                last_file_count: -1,
                last_disk_cache_save: None,
            }),
        }
    }

    /// 同步受管多开实例的独立 Codex 会话目录，使隔离实例各自采集原生 rate_limits
    pub fn sync_extra_codex_profile_dirs(&self, instances: &[ManagedAppInstance]) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let mut active_keys = HashSet::new();
        for inst in instances {
            let base = inst.base_seat_id.to_ascii_lowercase();
            if base != "codex" && base != "chatgpt" {
                continue;
            }
            let pdir = inst.profile_dir.trim();
            if pdir.is_empty() {
                continue;
            }
            let seat_key = format!("{base}:inst:{}", inst.id);
            active_keys.insert(seat_key.clone());
            inner
                .extra_codex_dirs
                .insert(seat_key, PathBuf::from(pdir).join("sessions"));
        }
        inner
            .extra_codex_dirs
            .retain(|k, _| active_keys.contains(k));
    }

    pub fn get_latest_codex_rate_limits(&self) -> HashMap<String, CodexRateLimitSnapshot> {
        self.inner
            .lock()
            .map(|g| g.latest_rate_limits.clone())
            .unwrap_or_default()
    }

    pub fn scan_incremental(&self) -> (Vec<UsageLogEntry>, SyncStatsResult) {
        let (entries, info, _) = self.scan_incremental_inner(true);
        (entries, info)
    }

    /// 高频增量扫描（支持 5 秒自动轮询；无变更时零克隆直接返回空 Vec，外层保留已加载数据）
    pub fn scan_incremental_with_change_flag(&self) -> (Vec<UsageLogEntry>, SyncStatsResult, bool) {
        self.scan_incremental_inner(false)
    }

    fn scan_incremental_inner(
        &self,
        always_return_entries: bool,
    ) -> (Vec<UsageLogEntry>, SyncStatsResult, bool) {
        let started = Instant::now();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        #[derive(Clone)]
        enum SourceKind {
            AgyDesktop,
            AgyCli,
            Claude,
            Codex(String),
        }

        let mut seen_files: HashSet<String> = HashSet::new();
        let mut candidates: Vec<(PathBuf, SourceKind)> = Vec::new();

        if self.antigravity_brain_dir.is_dir() {
            for f in safe_enumerate_files(&self.antigravity_brain_dir, "transcript.jsonl", true) {
                if seen_files.insert(normalize_key(&f)) {
                    candidates.push((f, SourceKind::AgyDesktop));
                }
            }
        }
        if self.antigravity_cli_brain_dir.is_dir() {
            for f in safe_enumerate_files(&self.antigravity_cli_brain_dir, "transcript.jsonl", true)
            {
                if seen_files.insert(normalize_key(&f)) {
                    candidates.push((f, SourceKind::AgyCli));
                }
            }
        }
        if self.claude_projects_dir.is_dir() {
            for f in safe_enumerate_files(&self.claude_projects_dir, ".jsonl", false) {
                if seen_files.insert(normalize_key(&f)) {
                    candidates.push((f, SourceKind::Claude));
                }
            }
        }
        if self.codex_sessions_dir.is_dir() {
            for f in safe_enumerate_files(&self.codex_sessions_dir, ".jsonl", false) {
                if seen_files.insert(normalize_key(&f)) {
                    candidates.push((f, SourceKind::Codex("codex".to_string())));
                }
            }
        }

        let extra_dirs: Vec<(String, PathBuf)> = inner
            .extra_codex_dirs
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (seat_key, dir) in extra_dirs {
            if dir.is_dir() {
                for f in safe_enumerate_files(&dir, ".jsonl", false) {
                    if seen_files.insert(normalize_key(&f)) {
                        candidates.push((f, SourceKind::Codex(seat_key.clone())));
                    }
                }
            }
        }

        let mut scanned_files = candidates.len() as i32;
        let mut reparsed_count = 0i32;
        let mut active_primary_keys: Vec<(String, PathBuf)> = Vec::with_capacity(candidates.len());
        let mut covered_agy_conv_tags: HashSet<String> = HashSet::new();

        // 阶段 1：仅对比 mtime + length 指纹，只解析变更文件，绝不深拷贝未变更文件的全量记录
        for (file, kind) in candidates {
            let key = normalize_key(&file);
            let Ok(meta) = fs::metadata(&file) else {
                continue;
            };
            let len = meta.len();
            if len == 0 {
                continue;
            }
            let write_nanos = system_time_to_nanos(meta.modified().ok());

            let cache_hit = inner
                .file_cache
                .get(&key)
                .is_some_and(|c| c.last_write_nanos == write_nanos && c.length == len);
            if !cache_hit {
                let head_fp = compute_head_fingerprint(&file).unwrap_or(0);
                let can_resume = inner.file_cache.get(&key).is_some_and(|c| {
                    c.inc.scanned_offset > 0
                        && len >= c.inc.scanned_offset
                        && c.inc.head_fingerprint != 0
                        && c.inc.head_fingerprint == head_fp
                });

                let (parsed, parsed_rl, mut next_inc) = if can_resume {
                    let prev = inner.file_cache.get(&key).cloned().unwrap();
                    let mut existing = prev.entries;
                    let mut inc = prev.inc;
                    let mut rl = prev.latest_rate_limit;
                    match kind {
                        SourceKind::AgyDesktop => {
                            let (delta, new_off, new_lines, ws) =
                                Self::parse_antigravity_transcript_from(
                                    &file,
                                    inc.scanned_offset,
                                    inc.line_count,
                                    inc.detected_workspace.clone(),
                                    "会话日志",
                                );
                            merge_usage_entries_by_id(&mut existing, delta);
                            inc.scanned_offset = new_off;
                            inc.line_count = new_lines;
                            inc.detected_workspace = ws;
                        }
                        SourceKind::AgyCli => {
                            let (delta, new_off, new_lines, ws) =
                                Self::parse_antigravity_transcript_from(
                                    &file,
                                    inc.scanned_offset,
                                    inc.line_count,
                                    inc.detected_workspace.clone(),
                                    "AGY CLI 日志",
                                );
                            merge_usage_entries_by_id(&mut existing, delta);
                            inc.scanned_offset = new_off;
                            inc.line_count = new_lines;
                            inc.detected_workspace = ws;
                        }
                        SourceKind::Claude => {
                            let (delta, new_off, new_lines, ws, prev_t, last_mid) =
                                Self::parse_claude_session_from(
                                    &file,
                                    inc.scanned_offset,
                                    inc.line_count,
                                    inc.detected_workspace.clone(),
                                    inc.claude_prev_time,
                                    inc.claude_last_msg_id.clone(),
                                );
                            merge_usage_entries_by_id(&mut existing, delta);
                            inc.scanned_offset = new_off;
                            inc.line_count = new_lines;
                            inc.detected_workspace = ws;
                            inc.claude_prev_time = prev_t;
                            inc.claude_last_msg_id = last_mid;
                        }
                        SourceKind::Codex(ref seat_key) => {
                            let cur_model = if inc.codex_current_model.is_empty() {
                                "codex-unknown".to_string()
                            } else {
                                inc.codex_current_model.clone()
                            };
                            let (delta, new_rl, new_off, new_lines, ws, next_model, next_cum, next_turn) =
                                Self::parse_codex_session_from(
                                    &file,
                                    seat_key,
                                    inc.scanned_offset,
                                    inc.line_count,
                                    inc.detected_workspace.clone(),
                                    cur_model,
                                    inc.codex_last_cumulative_total,
                                    inc.codex_turn_start_time,
                                );
                            merge_usage_entries_by_id(&mut existing, delta);
                            if new_rl.is_some() {
                                rl = new_rl;
                            }
                            inc.scanned_offset = new_off;
                            inc.line_count = new_lines;
                            inc.detected_workspace = ws;
                            inc.codex_current_model = next_model;
                            inc.codex_last_cumulative_total = next_cum;
                            inc.codex_turn_start_time = next_turn;
                        }
                    }
                    (existing, rl, inc)
                } else {
                    let mut inc = IncrementalParseState {
                        codex_last_cumulative_total: -1,
                        ..IncrementalParseState::default()
                    };
                    match kind {
                        SourceKind::AgyDesktop => {
                            let (list, off, lines, ws) = Self::parse_antigravity_transcript_from(
                                &file,
                                0,
                                0,
                                None,
                                "会话日志",
                            );
                            inc.scanned_offset = off;
                            inc.line_count = lines;
                            inc.detected_workspace = ws;
                            (list, None, inc)
                        }
                        SourceKind::AgyCli => {
                            let (list, off, lines, ws) = Self::parse_antigravity_transcript_from(
                                &file,
                                0,
                                0,
                                None,
                                "AGY CLI 日志",
                            );
                            inc.scanned_offset = off;
                            inc.line_count = lines;
                            inc.detected_workspace = ws;
                            (list, None, inc)
                        }
                        SourceKind::Claude => {
                            let (list, off, lines, ws, prev_t, last_mid) =
                                Self::parse_claude_session_from(&file, 0, 0, None, None, None);
                            inc.scanned_offset = off;
                            inc.line_count = lines;
                            inc.detected_workspace = ws;
                            inc.claude_prev_time = prev_t;
                            inc.claude_last_msg_id = last_mid;
                            (list, None, inc)
                        }
                        SourceKind::Codex(ref seat_key) => {
                            let (list, rl, off, lines, ws, next_model, next_cum, next_turn) =
                                Self::parse_codex_session_from(
                                    &file,
                                    seat_key,
                                    0,
                                    0,
                                    None,
                                    "codex-unknown".to_string(),
                                    -1,
                                    None,
                                );
                            inc.scanned_offset = off;
                            inc.line_count = lines;
                            inc.detected_workspace = ws;
                            inc.codex_current_model = next_model;
                            inc.codex_last_cumulative_total = next_cum;
                            inc.codex_turn_start_time = next_turn;
                            (list, rl, inc)
                        }
                    }
                };
                next_inc.head_fingerprint = head_fp;
                inner.file_cache.insert(
                    key.clone(),
                    CachedFileResult {
                        last_write_nanos: write_nanos,
                        length: len,
                        entries: parsed,
                        latest_rate_limit: parsed_rl,
                        inc: next_inc,
                    },
                );
                reparsed_count += 1;
            }

            if let Some(cached) = inner.file_cache.get(&key) {
                for item in &cached.entries {
                    if let Some(ref cid) = item.conversation_id {
                        if cid.len() > 4 && cid[..4].eq_ignore_ascii_case("agy:") {
                            covered_agy_conv_tags.insert(cid[4..].to_ascii_lowercase());
                        }
                    }
                }
            }
            active_primary_keys.push((key, file));
        }

        // 第二波补充源：零锁只读扫描 ~/.gemini/antigravity/conversations/*.db（仅补齐无 transcript.jsonl 的对话与 Swarm 子代理）
        let mut active_db_keys: Vec<(String, PathBuf)> = Vec::new();
        if self.antigravity_conversations_dir.is_dir() {
            let mut ws_map: Option<HashMap<String, String>> = None;
            let mut swarm_worker_ids: Option<HashSet<String>> = None;

            for db_file in safe_enumerate_files(&self.antigravity_conversations_dir, ".db", false) {
                let Some(conv_tag) = db_file.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if conv_tag.trim().is_empty()
                    || covered_agy_conv_tags.contains(&conv_tag.to_ascii_lowercase())
                {
                    continue;
                }

                let db_key = normalize_key(&db_file);
                seen_files.insert(db_key.clone());
                scanned_files += 1;

                let (wal_write, wal_len) =
                    AntigravityNativeTelemetryReader::get_wal_composite_fingerprint(&db_file);
                if wal_len == 0 {
                    continue;
                }

                let cache_hit = inner
                    .file_cache
                    .get(&db_key)
                    .is_some_and(|c| c.last_write_nanos == wal_write && c.length == wal_len);
                if !cache_hit {
                    let ws = ws_map.get_or_insert_with(|| {
                        AntigravityNativeTelemetryReader::read_workspace_summary_map(
                            &self.antigravity_root_dir,
                        )
                    });
                    let swarm = swarm_worker_ids.get_or_insert_with(|| {
                        AntigravityNativeTelemetryReader::discover_swarm_worker_conversation_ids(
                            &self.antigravity_brain_dir,
                        )
                    });
                    let ws_hint = ws.get(&conv_tag.to_ascii_lowercase()).map(|s| s.as_str());
                    let mut parsed = AntigravityNativeTelemetryReader::read_conversation_db(
                        &db_file, conv_tag, ws_hint,
                    );
                    if swarm.contains(&conv_tag.to_ascii_lowercase()) {
                        for e in &mut parsed {
                            e.source = "AGY Swarm 子代理".to_string();
                        }
                    }
                    inner.file_cache.insert(
                        db_key.clone(),
                        CachedFileResult {
                            last_write_nanos: wal_write,
                            length: wal_len,
                            entries: parsed,
                            latest_rate_limit: None,
                            inc: IncrementalParseState::default(),
                        },
                    );
                    reparsed_count += 1;
                }

                active_db_keys.push((db_key, db_file));
            }
        }

        let before_cache_len = inner.file_cache.len();
        inner.file_cache.retain(|k, _| seen_files.contains(k));
        let removed_any = inner.file_cache.len() < before_cache_len;
        inner
            .conversation_file_map
            .retain(|_, v| seen_files.contains(&normalize_key(v)));

        if reparsed_count > 0 || removed_any {
            let should_save = inner
                .last_disk_cache_save
                .is_none_or(|t| t.elapsed().as_secs() >= 10);
            if should_save {
                save_persisted_cache(&self.disk_cache_path, &inner.file_cache);
                inner.last_disk_cache_save = Some(Instant::now());
            }
        }

        let changed = inner.last_entry_count < 0
            || reparsed_count > 0
            || removed_any
            || scanned_files != inner.last_file_count;

        // 零克隆快路径：无任何文件增删改时直接返回空 Vec，避免每 5 秒全量深拷贝与排序
        if !changed && !always_return_entries {
            let info = SyncStatsResult {
                synced_at: Utc::now().fixed_offset(),
                scanned_files,
                parsed_entries: inner.last_entry_count.max(0),
                elapsed_ms: started.elapsed().as_millis() as i64,
            };
            return (Vec::new(), info, false);
        }

        // 阶段 2：仅在发生变更（或调用方显式要求全量记录）时合并去重并排序
        let mut all_entries: Vec<UsageLogEntry> = Vec::new();
        let mut seen_entry_ids: HashSet<String> = HashSet::new();
        let mut rate_limit_map: HashMap<String, CodexRateLimitSnapshot> = HashMap::new();
        let mut conv_map_updates: Vec<(String, PathBuf, bool)> = Vec::new();

        for (key, file) in active_primary_keys {
            let Some(cached) = inner.file_cache.get(&key) else {
                continue;
            };
            if let Some(ref rl_snap) = cached.latest_rate_limit {
                let rk = rl_snap.seat_key.to_ascii_lowercase();
                let replace = rate_limit_map
                    .get(&rk)
                    .is_none_or(|e| rl_snap.timestamp >= e.timestamp);
                if replace {
                    rate_limit_map.insert(rk, rl_snap.clone());
                }
            }
            for item in &cached.entries {
                if let Some(ref cid) = item.conversation_id {
                    if !cid.trim().is_empty() {
                        conv_map_updates.push((cid.to_ascii_lowercase(), file.clone(), true));
                    }
                }
                if seen_entry_ids.insert(item.id.clone()) {
                    all_entries.push(item.clone());
                }
            }
        }

        for (db_key, db_file) in active_db_keys {
            let Some(cached) = inner.file_cache.get(&db_key) else {
                continue;
            };
            for item in &cached.entries {
                if let Some(ref cid) = item.conversation_id {
                    if !cid.trim().is_empty() {
                        conv_map_updates.push((cid.to_ascii_lowercase(), db_file.clone(), false));
                    }
                }
                if seen_entry_ids.insert(item.id.clone()) {
                    all_entries.push(item.clone());
                }
            }
        }

        for (cid_key, file, is_primary) in conv_map_updates {
            if is_primary {
                let new_path_str = file.to_string_lossy().to_ascii_lowercase();
                let prefer_existing = inner
                    .conversation_file_map
                    .get(&cid_key)
                    .is_some_and(|existing| {
                        existing
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .contains(".system_generated")
                            && !new_path_str.contains(".system_generated")
                    });
                if !prefer_existing {
                    inner.conversation_file_map.insert(cid_key, file);
                }
            } else {
                inner.conversation_file_map.entry(cid_key).or_insert(file);
            }
        }

        inner.latest_rate_limits = rate_limit_map;
        all_entries.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        inner.last_file_count = scanned_files;
        inner.last_entry_count = all_entries.len() as i32;

        let info = SyncStatsResult {
            synced_at: Utc::now().fixed_offset(),
            scanned_files,
            parsed_entries: all_entries.len() as i32,
            elapsed_ms: started.elapsed().as_millis() as i64,
        };
        (all_entries, info, changed)
    }

    pub fn parse_antigravity_cli_transcript(file_path: &Path) -> Vec<UsageLogEntry> {
        Self::parse_antigravity_transcript_from(file_path, 0, 0, None, "AGY CLI 日志").0
    }

    /// 解析 Antigravity `transcript.jsonl`
    pub fn parse_antigravity_transcript(file_path: &Path) -> Vec<UsageLogEntry> {
        Self::parse_antigravity_transcript_from(file_path, 0, 0, None, "会话日志").0
    }

    fn parse_antigravity_transcript_from(
        file_path: &Path,
        start_offset: u64,
        start_line_idx: usize,
        initial_workspace: Option<String>,
        source_label: &str,
    ) -> (Vec<UsageLogEntry>, u64, usize, Option<String>) {
        let mut results = Vec::new();
        let file_tag = extract_antigravity_conversation_tag(file_path);
        let conv_id = format!("agy:{file_tag}");
        let mut detected_workspace = initial_workspace;

        struct PendingAgy {
            entry: UsageLogEntry,
            has_thinking: bool,
            thinking_chars: usize,
            explicit_ttft_sec: Option<f64>,
        }

        let mut pending: Vec<PendingAgy> = Vec::new();
        let mut timeline: Vec<(DateTime<FixedOffset>, Option<usize>)> = Vec::new();

        let (committed_offset, committed_lines) =
            stream_jsonl_lines(file_path, start_offset, start_line_idx, |idx, line| {
                let line_idx = idx + 1;
                if line.trim().is_empty() {
                    return;
                }
                if detected_workspace.is_none() {
                    detected_workspace = try_quick_extract_json_string(line, "\"workspace\"")
                        .or_else(|| try_quick_extract_json_string(line, "\"cwd\""))
                        .or_else(|| try_quick_extract_json_string(line, "\"working_directory\""));
                }

                if !line.contains("\"PLANNER_RESPONSE\"") {
                    if let Some(qts) = try_quick_extract_timestamp(line, "\"created_at\"") {
                        timeline.push((qts, None));
                    }
                    return;
                }

                let Ok(root) = serde_json::from_str::<Value>(line) else {
                    return;
                };
                let ts = try_read_timestamp(&root, "created_at");
                let step_type = try_get_string(&root, "type");
                if detected_workspace.is_none() {
                    detected_workspace = try_get_string(&root, "workspace")
                        .or_else(|| try_get_string(&root, "cwd"))
                        .or_else(|| try_get_string(&root, "working_directory"));
                }

                if step_type.as_deref() == Some("PLANNER_RESPONSE") {
                    let model = try_get_string(&root, "model")
                        .unwrap_or_else(|| "antigravity-unknown".to_string());
                    let input = try_get_i64(&root, "input_tokens");
                    let cache_read = try_get_i64(&root, "cache_read_tokens");
                    let output = try_get_i64(&root, "output_tokens");

                    if input + cache_read + output > 0 {
                        if let Some(ts_val) = ts {
                            let thinking = try_get_string(&root, "thinking");
                            let has_thinking =
                                thinking.as_deref().is_some_and(|t| !t.trim().is_empty());
                            let thinking_chars =
                                thinking.as_ref().map(|t| t.chars().count()).unwrap_or(0);

                            let mut ttft_ms = try_get_i64(&root, "first_token_ms");
                            if ttft_ms <= 0 {
                                ttft_ms = try_get_i64(&root, "ttft_ms");
                            }
                            let explicit_ttft = if ttft_ms > 0 {
                                Some(round1(ttft_ms as f64 / 1000.0))
                            } else {
                                None
                            };

                            let step_index = try_get_i64(&root, "step_index") as i32;
                            let entry = UsageLogEntry {
                                id: format!("agy:{file_tag}:{step_index}:{line_idx}"),
                                timestamp: ts_val,
                                app_name: "Antigravity".to_string(),
                                source: source_label.to_string(),
                                model,
                                effective_input_tokens: input,
                                output_tokens: output,
                                cache_read_tokens: cache_read,
                                cache_write_tokens: 0,
                                workspace: detected_workspace.clone(),
                                conversation_id: Some(conv_id.clone()),
                                ..UsageLogEntry::default()
                            };
                            let p_idx = pending.len();
                            pending.push(PendingAgy {
                                entry,
                                has_thinking,
                                thinking_chars,
                                explicit_ttft_sec: explicit_ttft,
                            });
                            timeline.push((ts_val, Some(p_idx)));
                            return;
                        }
                    }
                }

                if let Some(ts_val) = ts {
                    timeline.push((ts_val, None));
                }
            })
            .unwrap_or((start_offset, start_line_idx));

        // 向后匹配后续步骤时间戳计算耗时、流速与 TTFT
        for i in 0..timeline.len() {
            let Some(p_idx) = timeline[i].1 else {
                continue;
            };
            let start_ts = timeline[i].0;
            let mut duration_sec = 0.0;
            for &(next_ts, _) in &timeline[i + 1..] {
                let diff = (next_ts - start_ts).num_milliseconds() as f64 / 1000.0;
                if diff > 0.05 {
                    if diff <= 600.0 {
                        duration_sec = round1(diff);
                    }
                    break;
                }
            }

            let p = &mut pending[p_idx];
            p.entry.duration_seconds = duration_sec;
            p.entry.tokens_per_second = if duration_sec >= 0.2 && p.entry.output_tokens > 0 {
                Some(round1(p.entry.output_tokens as f64 / duration_sec))
            } else {
                None
            };
            p.entry.first_token_seconds = p.explicit_ttft_sec.or_else(|| {
                estimate_first_token_seconds(
                    duration_sec,
                    p.entry.effective_input_tokens + p.entry.cache_read_tokens,
                    p.entry.output_tokens,
                    p.has_thinking,
                    p.thinking_chars,
                )
            });
            if p.entry
                .workspace
                .as_deref()
                .is_none_or(|w| w.trim().is_empty())
            {
                p.entry.workspace = detected_workspace.clone();
            }
            results.push(p.entry.clone());
        }

        (results, committed_offset, committed_lines, detected_workspace)
    }

    /// 解析 Claude Code 项目会话 JSONL（按 `message.id` 去重取终态，修复流式切片 TPS 虚高）
    pub fn parse_claude_session(file_path: &Path) -> Vec<UsageLogEntry> {
        Self::parse_claude_session_from(file_path, 0, 0, None, None, None).0
    }

    #[allow(clippy::type_complexity)]
    fn parse_claude_session_from(
        file_path: &Path,
        start_offset: u64,
        start_line_idx: usize,
        initial_workspace: Option<String>,
        initial_prev_time: Option<DateTime<FixedOffset>>,
        initial_last_msg_id: Option<String>,
    ) -> (
        Vec<UsageLogEntry>,
        u64,
        usize,
        Option<String>,
        Option<DateTime<FixedOffset>>,
        Option<String>,
    ) {
        let mut by_message_id: HashMap<String, UsageLogEntry> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut msg_start_times: HashMap<String, DateTime<FixedOffset>> = HashMap::new();

        let session_tag = file_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("session")
            .to_string();
        let conv_id = format!("claude:{session_tag}");
        let mut detected_workspace = initial_workspace;
        let mut prev_time = initial_prev_time;
        let mut last_msg_id = initial_last_msg_id;

        let (committed_offset, committed_lines) =
            stream_jsonl_lines(file_path, start_offset, start_line_idx, |idx, line| {
                let seq = idx + 1;
                if line.trim().is_empty() {
                    return;
                }
                if detected_workspace.is_none() && line.contains("\"cwd\"") {
                    detected_workspace = try_quick_extract_json_string(line, "\"cwd\"");
                }
                if !line.contains("\"usage\"") {
                    if let Some(qts) = try_quick_extract_timestamp(line, "\"timestamp\"") {
                        prev_time = Some(qts);
                        last_msg_id = None;
                    }
                    return;
                }

                let Ok(root) = serde_json::from_str::<Value>(line) else {
                    return;
                };
                let ts = try_read_timestamp(&root, "timestamp");
                if detected_workspace.is_none() {
                    detected_workspace = try_get_string(&root, "cwd");
                }
                let mut cur_msg_id: Option<String> = None;

                if let Some(msg) = root.get("message").and_then(|v| v.as_object()) {
                    if let Some(usage_val) = msg.get("usage").filter(|v| v.is_object()) {
                        let model = msg
                            .get("model")
                            .and_then(|v| v.as_str())
                            .unwrap_or("claude-unknown")
                            .to_string();
                        if model == "<synthetic>" {
                            if ts.is_some() {
                                prev_time = ts;
                                last_msg_id = None;
                            }
                            return;
                        }

                        let input = try_get_i64(usage_val, "input_tokens");
                        let cache_write = try_get_i64(usage_val, "cache_creation_input_tokens");
                        let cache_read = try_get_i64(usage_val, "cache_read_input_tokens");
                        let output = try_get_i64(usage_val, "output_tokens");

                        if input + cache_write + cache_read + output > 0 {
                            if let Some(ts_val) = ts {
                                let msg_id = msg
                                    .get("id")
                                    .and_then(|v| v.as_str())
                                    .filter(|s| !s.is_empty())
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| format!("{session_tag}:{seq}"));
                                cur_msg_id = Some(msg_id.clone());

                                let turn_start = *msg_start_times
                                    .entry(msg_id.clone())
                                    .or_insert_with(|| prev_time.unwrap_or(ts_val));

                                let diff = (ts_val - turn_start).num_milliseconds() as f64 / 1000.0;
                                let duration_sec = if diff > 0.05 && diff <= 600.0 {
                                    round1(diff)
                                } else {
                                    0.0
                                };
                                let tps = if duration_sec >= 0.2 && output > 0 {
                                    Some(round1(output as f64 / duration_sec))
                                } else {
                                    None
                                };

                                let candidate = UsageLogEntry {
                                    id: format!("claude:{session_tag}:{msg_id}"),
                                    timestamp: ts_val,
                                    app_name: "Claude Code".to_string(),
                                    source: "会话日志".to_string(),
                                    model,
                                    effective_input_tokens: input,
                                    cache_write_tokens: cache_write,
                                    cache_read_tokens: cache_read,
                                    output_tokens: output,
                                    duration_seconds: duration_sec,
                                    first_token_seconds: estimate_first_token_seconds(
                                        duration_sec,
                                        input + cache_read + cache_write,
                                        output,
                                        false,
                                        0,
                                    ),
                                    tokens_per_second: tps,
                                    workspace: detected_workspace.clone(),
                                    conversation_id: Some(conv_id.clone()),
                                    ..UsageLogEntry::default()
                                };

                                let replace = match by_message_id.get(&msg_id) {
                                    None => {
                                        order.push(msg_id.clone());
                                        true
                                    }
                                    Some(existing) => {
                                        candidate.total_tokens() >= existing.total_tokens()
                                    }
                                };
                                if replace {
                                    by_message_id.insert(msg_id, candidate);
                                }
                            }
                        }
                    }
                }

                if ts.is_some() && (cur_msg_id.is_none() || cur_msg_id != last_msg_id) {
                    prev_time = ts;
                    last_msg_id = cur_msg_id;
                }
            })
            .unwrap_or((start_offset, start_line_idx));

        let mut out = Vec::with_capacity(order.len());
        for k in order {
            if let Some(mut v) = by_message_id.remove(&k) {
                if v.workspace.as_deref().is_none_or(|w| w.trim().is_empty()) {
                    v.workspace = detected_workspace.clone();
                }
                out.push(v);
            }
        }
        (
            out,
            committed_offset,
            committed_lines,
            detected_workspace,
            prev_time,
            last_msg_id,
        )
    }

    pub fn parse_codex_session(file_path: &Path) -> Vec<UsageLogEntry> {
        Self::parse_codex_session_with_rate_limit(file_path, "codex").0
    }

    /// 解析 OpenAI Codex 会话 JSONL（关联 `turn_context.model`、`token_count` 与原生 `rate_limits`）
    pub fn parse_codex_session_with_rate_limit(
        file_path: &Path,
        seat_key: &str,
    ) -> (Vec<UsageLogEntry>, Option<CodexRateLimitSnapshot>) {
        let (list, rl, ..) = Self::parse_codex_session_from(
            file_path,
            seat_key,
            0,
            0,
            None,
            "codex-unknown".to_string(),
            -1,
            None,
        );
        (list, rl)
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn parse_codex_session_from(
        file_path: &Path,
        seat_key: &str,
        start_offset: u64,
        start_line_idx: usize,
        initial_workspace: Option<String>,
        initial_model: String,
        initial_last_cumulative: i64,
        initial_turn_start: Option<DateTime<FixedOffset>>,
    ) -> (
        Vec<UsageLogEntry>,
        Option<CodexRateLimitSnapshot>,
        u64,
        usize,
        Option<String>,
        String,
        i64,
        Option<DateTime<FixedOffset>>,
    ) {
        let mut results = Vec::new();
        let mut latest_rate_limit: Option<CodexRateLimitSnapshot> = None;

        let session_tag = file_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("session")
            .to_string();
        let conv_id = format!("codex:{session_tag}");
        let mut current_model = initial_model;
        let mut detected_workspace = initial_workspace;
        let mut turn_start_time = initial_turn_start;
        let mut last_cumulative_total = initial_last_cumulative;

        let (committed_offset, committed_lines) =
            stream_jsonl_lines(file_path, start_offset, start_line_idx, |idx, line| {
                let seq = (idx + 1) as i64;
                if line.trim().is_empty() {
                    return;
                }
                if detected_workspace.is_none() && line.contains("\"cwd\"") {
                    detected_workspace = try_quick_extract_json_string(line, "\"cwd\"");
                }
                if !line.contains("\"turn_context\"")
                    && !line.contains("\"token_count\"")
                    && !line.contains("\"task_started\"")
                {
                    return;
                }

                let Ok(root) = serde_json::from_str::<Value>(line) else {
                    return;
                };
                let row_type = try_get_string(&root, "type");
                let ts = try_read_timestamp(&root, "timestamp");

                if row_type.as_deref() == Some("turn_context") {
                    if let Some(tc) = root.get("payload") {
                        if let Some(m) =
                            try_get_string(tc, "model").filter(|s| !s.trim().is_empty())
                        {
                            current_model = m;
                        }
                        if detected_workspace.is_none() {
                            detected_workspace = try_get_string(tc, "cwd");
                        }
                        if ts.is_some() {
                            turn_start_time = ts;
                        }
                    }
                } else if row_type.as_deref() == Some("event_msg") {
                    if let Some(payload) = root.get("payload") {
                        let p_type = try_get_string(payload, "type");
                        if detected_workspace.is_none() {
                            detected_workspace = try_get_string(payload, "cwd");
                        }
                        if p_type.as_deref() == Some("task_started") && ts.is_some() {
                            turn_start_time = ts;
                        } else if p_type.as_deref() == Some("token_count") {
                            if let Some(rl_el) =
                                payload.get("rate_limits").filter(|v| v.is_object())
                            {
                                let ev_ts = ts.unwrap_or_else(|| Utc::now().fixed_offset());
                                if let Some(extracted) =
                                    try_extract_codex_rate_limit(rl_el, ev_ts, seat_key)
                                {
                                    latest_rate_limit = Some(extracted);
                                }
                            }

                            if let Some(info) = payload.get("info").filter(|v| v.is_object()) {
                                if let Some(last_usage) =
                                    info.get("last_token_usage").filter(|v| v.is_object())
                                {
                                    let cumulative = info
                                        .get("total_token_usage")
                                        .filter(|v| v.is_object())
                                        .map(|tot| try_get_i64(tot, "total_tokens"))
                                        .unwrap_or(seq);

                                    if cumulative == last_cumulative_total {
                                        return;
                                    }
                                    last_cumulative_total = cumulative;

                                    let raw_input = try_get_i64(last_usage, "input_tokens");
                                    let cache_read =
                                        try_get_i64(last_usage, "cached_input_tokens");
                                    let cache_write =
                                        try_get_i64(last_usage, "cache_write_input_tokens");
                                    let output = try_get_i64(last_usage, "output_tokens");
                                    let effective_input = (raw_input - cache_read).max(0);

                                    if effective_input + cache_read + cache_write + output > 0 {
                                        if let Some(ts_val) = ts {
                                            let mut duration_sec = 0.0;
                                            if let Some(t_start) = turn_start_time {
                                                let diff = (ts_val - t_start).num_milliseconds()
                                                    as f64
                                                    / 1000.0;
                                                if diff > 0.05 && diff <= 600.0 {
                                                    duration_sec = round1(diff);
                                                }
                                            }
                                            let tps = if duration_sec >= 0.2 && output > 0 {
                                                Some(round1(output as f64 / duration_sec))
                                            } else {
                                                None
                                            };
                                            results.push(UsageLogEntry {
                                                id: format!("codex:{session_tag}:{seq}"),
                                                timestamp: ts_val,
                                                app_name: if seat_key == "codex" {
                                                    "Codex".to_string()
                                                } else {
                                                    seat_key.to_string()
                                                },
                                                source: "会话日志".to_string(),
                                                model: current_model.clone(),
                                                effective_input_tokens: effective_input,
                                                cache_read_tokens: cache_read,
                                                cache_write_tokens: cache_write,
                                                output_tokens: output,
                                                duration_seconds: duration_sec,
                                                tokens_per_second: tps,
                                                workspace: detected_workspace.clone(),
                                                conversation_id: Some(conv_id.clone()),
                                                ..UsageLogEntry::default()
                                            });
                                            turn_start_time = Some(ts_val);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            })
            .unwrap_or((start_offset, start_line_idx));

        if let Some(ref ws) = detected_workspace {
            if !ws.trim().is_empty() {
                for r in &mut results {
                    if r.workspace.as_deref().is_none_or(|w| w.trim().is_empty()) {
                        r.workspace = Some(ws.clone());
                    }
                }
            }
        }

        (
            results,
            latest_rate_limit,
            committed_offset,
            committed_lines,
            detected_workspace,
            current_model,
            last_cumulative_total,
            turn_start_time,
        )
    }

    /// 按需读取单个会话的上下文膨胀轨迹与工具调用元数据（绝不读取提示词与代码正文）
    pub fn build_conversation_audit(
        &self,
        conversation_id: &str,
        pricing: &ModelPricingCatalog,
    ) -> Option<ConversationAuditReport> {
        let trimmed = conversation_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let cid_key = trimmed.to_ascii_lowercase();
        let mut file_path = self
            .inner
            .lock()
            .ok()
            .and_then(|g| g.conversation_file_map.get(&cid_key).cloned());

        if file_path.as_ref().is_none_or(|p| !p.is_file()) {
            self.scan_incremental_with_change_flag();
            file_path = self
                .inner
                .lock()
                .ok()
                .and_then(|g| g.conversation_file_map.get(&cid_key).cloned());
        }
        let file_path = file_path.filter(|p| p.is_file())?;

        let mut entries: Vec<UsageLogEntry>;
        let app_name: &str;
        let mut turn_tools: HashMap<usize, Vec<String>> = HashMap::new();
        let mut tool_counts: HashMap<String, i32> = HashMap::new();

        if cid_key.starts_with("claude:") {
            app_name = "Claude Code";
            entries = Self::parse_claude_session(&file_path);
            entries.sort_by_key(|e| e.timestamp);

            let mut tools_by_msg: HashMap<String, Vec<String>> = HashMap::new();
            let _ = stream_jsonl_lines(&file_path, 0, 0, |_, line| {
                if !line.contains("\"tool_use\"") {
                    return;
                }
                let Ok(root) = serde_json::from_str::<Value>(line) else {
                    return;
                };
                if let Some(msg) = root.get("message") {
                    let Some(msg_id) = try_get_string(msg, "id") else {
                        return;
                    };
                    if let Some(content) = msg.get("content").and_then(|c| c.as_array()) {
                        for block in content {
                            if try_get_string(block, "type").as_deref() == Some("tool_use") {
                                if let Some(t_name) =
                                    try_get_string(block, "name").filter(|s| !s.trim().is_empty())
                                {
                                    tools_by_msg
                                        .entry(msg_id.clone())
                                        .or_default()
                                        .push(t_name.clone());
                                    *tool_counts.entry(t_name).or_insert(0) += 1;
                                }
                            }
                        }
                    }
                }
            });

            let session_tag = file_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("session");
            let prefix = format!("claude:{session_tag}:");
            for (i, e) in entries.iter().enumerate() {
                let msg_key = e.id.strip_prefix(&prefix).unwrap_or(&e.id);
                if let Some(t_list) = tools_by_msg.get(msg_key) {
                    turn_tools.insert(i, t_list.clone());
                }
            }
        } else if cid_key.starts_with("codex:") {
            app_name = "Codex";
            entries = Self::parse_codex_session(&file_path);
            entries.sort_by_key(|e| e.timestamp);

            let mut current_turn: isize = -1;
            let mut codex_turn_count: usize = 0;
            let mut prev_cum: i64 = -1;

            let _ = stream_jsonl_lines(&file_path, 0, 0, |_, line| {
                if !line.contains("token_count")
                    && !line.contains("function_call")
                    && !line.contains("custom_tool_call")
                    && !line.contains("local_shell_call")
                {
                    return;
                }
                let Ok(root) = serde_json::from_str::<Value>(line) else {
                    return;
                };
                let row_type = try_get_string(&root, "type");
                if row_type.as_deref() == Some("event_msg") {
                    if let Some(payload) = root.get("payload") {
                        if try_get_string(payload, "type").as_deref() == Some("token_count")
                            && codex_turn_count < entries.len()
                        {
                            let cur_cum = payload
                                .get("info")
                                .and_then(|i| i.get("total_token_usage"))
                                .map(|tot| try_get_i64(tot, "total_tokens"))
                                .unwrap_or(-1);
                            if cur_cum <= 0 || cur_cum != prev_cum {
                                if cur_cum > 0 {
                                    prev_cum = cur_cum;
                                }
                                current_turn =
                                    codex_turn_count.min(entries.len().saturating_sub(1)) as isize;
                                codex_turn_count += 1;
                            }
                        }
                    }
                } else if row_type.as_deref() == Some("response_item") && !entries.is_empty() {
                    if let Some(r_payload) = root.get("payload") {
                        let t_name = match try_get_string(r_payload, "type").as_deref() {
                            Some("function_call" | "custom_tool_call") => {
                                try_get_string(r_payload, "name")
                            }
                            Some("local_shell_call") => Some("shell".to_string()),
                            _ => None,
                        };
                        if let Some(t_name) = t_name.filter(|s| !s.trim().is_empty()) {
                            let target_idx = if current_turn < 0 {
                                0
                            } else {
                                (current_turn as usize).min(entries.len() - 1)
                            };
                            turn_tools
                                .entry(target_idx)
                                .or_default()
                                .push(t_name.clone());
                            *tool_counts.entry(t_name).or_insert(0) += 1;
                        }
                    }
                }
            });
        } else {
            app_name = "Antigravity";
            let is_db = file_path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("db"));
            if is_db {
                let conv_tag = file_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("agy");
                entries = AntigravityNativeTelemetryReader::read_conversation_db(
                    &file_path, conv_tag, None,
                );
                entries.sort_by_key(|e| e.timestamp);
            } else {
                entries = Self::parse_antigravity_transcript(&file_path);
                entries.sort_by_key(|e| e.timestamp);

                let mut planner_idx: isize = -1;
                let _ = stream_jsonl_lines(&file_path, 0, 0, |_, line| {
                    if !line.contains("PLANNER_RESPONSE")
                        && !line.contains("tool_calls")
                        && !line.contains("TOOL_CALL")
                        && !line.contains("COMMAND_EXECUTION")
                    {
                        return;
                    }
                    let Ok(root) = serde_json::from_str::<Value>(line) else {
                        return;
                    };
                    let st = try_get_string(&root, "type");
                    if st.as_deref() == Some("PLANNER_RESPONSE") {
                        let tok = try_get_i64(&root, "input_tokens")
                            + try_get_i64(&root, "cache_read_tokens")
                            + try_get_i64(&root, "output_tokens");
                        if tok > 0 && !entries.is_empty() {
                            planner_idx = ((planner_idx + 1) as usize)
                                .min(entries.len().saturating_sub(1))
                                as isize;
                        }
                        if planner_idx >= 0 {
                            if let Some(tc_arr) = root.get("tool_calls").and_then(|v| v.as_array())
                            {
                                for tc in tc_arr {
                                    let t_name = try_get_string(tc, "name")
                                        .or_else(|| try_get_string(tc, "tool_name"))
                                        .or_else(|| {
                                            tc.get("function")
                                                .and_then(|f| try_get_string(f, "name"))
                                        });
                                    if let Some(t_name) = t_name.filter(|s| !s.trim().is_empty()) {
                                        turn_tools
                                            .entry(planner_idx as usize)
                                            .or_default()
                                            .push(t_name.clone());
                                        *tool_counts.entry(t_name).or_insert(0) += 1;
                                    }
                                }
                            }
                        }
                    } else if matches!(
                        st.as_deref(),
                        Some("TOOL_CALL" | "COMMAND_EXECUTION" | "CODE_ACTION")
                    ) && planner_idx >= 0
                    {
                        let t_name = try_get_string(&root, "tool_name")
                            .or_else(|| try_get_string(&root, "name"))
                            .or(st);
                        if let Some(t_name) = t_name.filter(|s| !s.trim().is_empty()) {
                            turn_tools
                                .entry(planner_idx as usize)
                                .or_default()
                                .push(t_name.clone());
                            *tool_counts.entry(t_name).or_insert(0) += 1;
                        }
                    }
                });
            }
        }

        let mut total_cost = 0.0;
        let mut total_saved = 0.0;
        let mut peak_context = 0i64;
        let mut first_context = 0i64;
        let mut last_context = 0i64;
        let mut turns = Vec::with_capacity(entries.len());

        for (i, e) in entries.iter().enumerate() {
            let (cost, saved, is_priced) = pricing.calculate_cost_and_savings(e);
            if is_priced {
                if let Some(c) = cost {
                    total_cost += c;
                }
            }
            total_saved += saved;

            let ctx = e.effective_input_tokens + e.cache_read_tokens + e.cache_write_tokens;
            if i == 0 {
                first_context = ctx;
            }
            last_context = ctx;
            if ctx > peak_context {
                peak_context = ctx;
            }

            turns.push(ConversationTurnAudit {
                turn_index: (i + 1) as i32,
                timestamp: e.timestamp,
                model: e.model.clone(),
                input_tokens: e.effective_input_tokens,
                output_tokens: e.output_tokens,
                cache_read_tokens: e.cache_read_tokens,
                cumulative_context_tokens: ctx,
                duration_seconds: e.duration_seconds,
                cost_usd: if is_priced { cost } else { None },
                tools_called: turn_tools.remove(&i).unwrap_or_default(),
            });
        }

        let growth_ratio = if first_context > 0 {
            round2(last_context as f64 / first_context as f64)
        } else {
            1.0
        };
        let hint = if peak_context >= 100_000 {
            Some(format!(
                "峰值上下文达 {} Tokens，建议开启新会话或执行 /compact 以减少高额输入成本与首字延迟。",
                format_thousands(peak_context)
            ))
        } else if growth_ratio >= 4.0 || turns.len() >= 25 {
            Some(format!(
                "对话共 {} 轮且上下文膨胀 {:.1}x，适时拆分任务会话可显著提升命中率与响应速度。",
                turns.len(),
                growth_ratio
            ))
        } else {
            None
        };

        let mut tool_breakdown: Vec<ToolUsageItem> = tool_counts
            .into_iter()
            .map(|(tool_name, calls)| ToolUsageItem { tool_name, calls })
            .collect();
        tool_breakdown.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.tool_name.cmp(&b.tool_name)));

        Some(ConversationAuditReport {
            conversation_id: trimmed.to_string(),
            app_name: entries
                .first()
                .map(|e| e.app_name.clone())
                .unwrap_or_else(|| app_name.to_string()),
            workspace: entries
                .iter()
                .filter_map(|e| e.workspace.as_deref())
                .find(|w| !w.trim().is_empty())
                .map(|s| s.to_string()),
            file_path: Some(file_path.to_string_lossy().into_owned()),
            total_turns: turns.len() as i32,
            peak_context_tokens: peak_context,
            total_cost_usd: round4(total_cost),
            total_cache_saved_usd: round4(total_saved),
            context_growth_ratio: growth_ratio,
            optimization_hint: hint,
            tool_breakdown,
            turns,
        })
    }
}

fn try_extract_codex_rate_limit(
    rl_el: &Value,
    event_ts: DateTime<FixedOffset>,
    seat_key: &str,
) -> Option<CodexRateLimitSnapshot> {
    fn read_bucket(root: &Value, prop: &str) -> (Option<f64>, Option<i32>, Option<DateTime<FixedOffset>>) {
        let Some(b) = root.get(prop).filter(|v| v.is_object()) else {
            return (None, None, None);
        };
        let pct = b
            .get("used_percent")
            .and_then(|v| v.as_f64())
            .map(|p| round1(p).clamp(0.0, 100.0));
        let mins = b
            .get("window_minutes")
            .and_then(|v| v.as_i64())
            .filter(|&w| w > 0 && w <= i32::MAX as i64)
            .map(|w| w as i32);
        let reset_at = b
            .get("resets_at")
            .and_then(|v| v.as_i64())
            .filter(|&sec| sec > 946_684_800)
            .and_then(|sec| Utc.timestamp_opt(sec, 0).single())
            .map(|dt| dt.with_timezone(&Local).fixed_offset());
        (pct, mins, reset_at)
    }

    let (p_pct, p_mins, p_reset) = read_bucket(rl_el, "primary");
    let (s_pct, s_mins, s_reset) = read_bucket(rl_el, "secondary");

    let mut has_credits = false;
    let mut unlimited = false;
    let mut balance: Option<f64> = None;
    if let Some(cr_el) = rl_el.get("credits").filter(|v| v.is_object()) {
        has_credits = cr_el.get("has_credits").and_then(|v| v.as_bool()).unwrap_or(false);
        unlimited = cr_el.get("unlimited").and_then(|v| v.as_bool()).unwrap_or(false);
        if let Some(bal_el) = cr_el.get("balance") {
            if let Some(s) = bal_el.as_str() {
                if let Ok(b) = s.trim().parse::<f64>() {
                    balance = Some(round2(b));
                }
            } else if let Some(b) = bal_el.as_f64() {
                balance = Some(round2(b));
            }
        }
    }

    if p_mins.is_none()
        && s_mins.is_none()
        && !(has_credits && balance.is_some_and(|b| b > 0.0))
        && !unlimited
    {
        return None;
    }

    let mut plan_type = try_get_string(rl_el, "plan_type");
    if plan_type.as_deref().is_none_or(|s| s.trim().is_empty()) {
        let lid = try_get_string(rl_el, "limit_name").or_else(|| try_get_string(rl_el, "limit_id"));
        if let Some(l) = lid {
            if !l.trim().is_empty() && !l.eq_ignore_ascii_case("codex") {
                plan_type = Some(l);
            }
        }
    }

    Some(CodexRateLimitSnapshot {
        seat_key: seat_key.to_string(),
        timestamp: event_ts,
        plan_type,
        primary_used_percent: p_pct,
        primary_window_minutes: p_mins,
        primary_resets_at: p_reset,
        secondary_used_percent: s_pct,
        secondary_window_minutes: s_mins,
        secondary_resets_at: s_reset,
        has_credits,
        unlimited_credits: unlimited,
        credits_balance: balance,
    })
}

fn estimate_first_token_seconds(
    duration_sec: f64,
    prompt_tokens: i64,
    output_tokens: i64,
    has_thinking: bool,
    thinking_chars: usize,
) -> Option<f64> {
    if duration_sec < 0.2 {
        return None;
    }
    let prefill_ratio = (0.08 + (prompt_tokens.max(100) as f64).log10() * 0.05).clamp(0.12, 0.35);
    let mut think_boost = 0.0;
    if has_thinking {
        let approx_think = thinking_chars as f64 / 3.5;
        let total_gen = (approx_think + output_tokens as f64).max(1.0);
        think_boost = ((approx_think / total_gen) * 0.52).clamp(0.12, 0.45);
    }
    let ratio = (prefill_ratio + think_boost).clamp(0.12, 0.78);
    let mut est = round1(duration_sec * ratio);
    if est >= duration_sec {
        est = round1((duration_sec - 0.1).max(0.1));
    }
    Some(est.max(0.1))
}

fn load_persisted_cache(path: &Path, cache: &mut HashMap<String, CachedFileResult>) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() == 0 || meta.len() > 32 * 1024 * 1024 {
        return;
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let Ok(doc) = serde_json::from_str::<PersistedScanCacheDoc>(&raw) else {
        return;
    };
    if doc.version != 1 {
        return;
    }
    for (k, v) in doc.files {
        cache.insert(
            k.to_ascii_lowercase(),
            CachedFileResult {
                last_write_nanos: v.last_write_utc_nanos,
                length: v.length,
                entries: v.entries,
                latest_rate_limit: v.latest_rate_limit,
                inc: IncrementalParseState {
                    scanned_offset: v.scanned_offset,
                    line_count: v.line_count,
                    head_fingerprint: v.head_fingerprint,
                    codex_last_cumulative_total: -1,
                    ..IncrementalParseState::default()
                },
            },
        );
    }
}

fn save_persisted_cache(path: &Path, cache: &HashMap<String, CachedFileResult>) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut files = HashMap::with_capacity(cache.len());
    for (k, v) in cache {
        files.insert(
            k.clone(),
            PersistedFileCacheItem {
                last_write_utc_nanos: v.last_write_nanos,
                length: v.length,
                entries: v.entries.clone(),
                latest_rate_limit: v.latest_rate_limit.clone(),
                scanned_offset: v.inc.scanned_offset,
                line_count: v.inc.line_count,
                head_fingerprint: v.inc.head_fingerprint,
            },
        );
    }
    let doc = PersistedScanCacheDoc { version: 1, files };
    if let Ok(json) = serde_json::to_string(&doc) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

/// 计算文件头部前 256 字节的 FNV-1a 64 位指纹，用于检测日志轮转/截断重写
fn compute_head_fingerprint(path: &Path) -> Option<u64> {
    let mut file = File::open(path).ok()?;
    let mut buf = [0u8; 256];
    let n = file.read(&mut buf).ok()?;
    if n == 0 {
        return None;
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in &buf[..n] {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Some(if hash == 0 { 1 } else { hash })
}

/// 单缓冲流式逐行读取 JSONL（避免将百 MB 会话日志一次性 `collect()` 进内存）；
/// 仅当行以 `\n` 完整结尾时才推进 `committed_offset` 与 `committed_lines`，确保并发追加半行时下次续读不漏数据。
fn stream_jsonl_lines(
    path: &Path,
    start_offset: u64,
    start_line_idx: usize,
    mut on_line: impl FnMut(usize, &str),
) -> io::Result<(u64, usize)> {
    let mut file = File::open(path)?;
    if start_offset > 0 {
        file.seek(SeekFrom::Start(start_offset))?;
    }
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut raw_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut committed_offset = start_offset;
    let mut committed_lines = start_line_idx;
    let mut current_line_idx = start_line_idx;

    loop {
        raw_buf.clear();
        let read_bytes = reader.read_until(b'\n', &mut raw_buf)?;
        if read_bytes == 0 {
            break;
        }
        let ends_with_newline = raw_buf.ends_with(b"\n");
        let line_str = String::from_utf8_lossy(&raw_buf);
        let trimmed_eol = line_str.trim_end_matches(['\r', '\n']);
        on_line(current_line_idx, trimmed_eol);
        current_line_idx += 1;
        if ends_with_newline {
            committed_offset = committed_offset.saturating_add(read_bytes as u64);
            committed_lines = current_line_idx;
        }
    }

    Ok((committed_offset, committed_lines))
}

fn merge_usage_entries_by_id(existing: &mut Vec<UsageLogEntry>, incoming: Vec<UsageLogEntry>) {
    if incoming.is_empty() {
        return;
    }
    let mut index_by_id: HashMap<String, usize> = existing
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.clone(), i))
        .collect();
    for item in incoming {
        if let Some(&idx) = index_by_id.get(&item.id) {
            if item.total_tokens() >= existing[idx].total_tokens() {
                existing[idx] = item;
            }
        } else {
            let idx = existing.len();
            index_by_id.insert(item.id.clone(), idx);
            existing.push(item);
        }
    }
}

fn safe_enumerate_files(root_dir: &Path, needle: &str, exact_name: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_dir_bounded(root_dir, needle, exact_name, 0, 6, &mut out);
    out
}

fn walk_dir_bounded(
    dir: &Path,
    needle: &str,
    exact_name: bool,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<PathBuf>,
) {
    if depth > max_depth {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            walk_dir_bounded(&path, needle, exact_name, depth + 1, max_depth, out);
        } else if ft.is_file() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let matched = if exact_name {
                name == needle
            } else {
                name.ends_with(needle)
            };
            if matched {
                out.push(path);
            }
        }
    }
}

fn extract_antigravity_conversation_tag(file_path: &Path) -> String {
    let Some(parent) = file_path.parent() else {
        return "agy".to_string();
    };
    let folder = parent
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("agy");
    if folder.eq_ignore_ascii_case("logs") {
        if let Some(sys_gen) = parent.parent() {
            let is_sys = sys_gen
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case(".system_generated"));
            let conv_dir = if is_sys { sys_gen.parent() } else { Some(sys_gen) };
            if let Some(conv_name) = conv_dir.and_then(|d| d.file_name()).and_then(|s| s.to_str()) {
                if !conv_name.trim().is_empty() {
                    return conv_name.to_string();
                }
            }
        }
    }
    if folder.trim().is_empty() {
        "agy".to_string()
    } else {
        folder.to_string()
    }
}

fn normalize_key(path: &Path) -> String {
    path.to_string_lossy().to_ascii_lowercase()
}

fn system_time_to_nanos(st: Option<SystemTime>) -> i64 {
    st.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

fn try_get_string(val: &Value, prop: &str) -> Option<String> {
    val.get(prop)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn try_get_i64(val: &Value, prop: &str) -> i64 {
    val.get(prop).and_then(|v| v.as_i64()).unwrap_or(0)
}

fn try_read_timestamp(val: &Value, prop: &str) -> Option<DateTime<FixedOffset>> {
    let raw = val.get(prop)?.as_str()?;
    parse_iso_to_local(raw)
}

fn parse_iso_to_local(raw: &str) -> Option<DateTime<FixedOffset>> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&Local).fixed_offset())
}

fn try_quick_extract_timestamp(line: &str, quoted_key: &str) -> Option<DateTime<FixedOffset>> {
    let key_idx = line.find(quoted_key)?;
    let after_key = &line[key_idx + quoted_key.len()..];
    let colon_idx = after_key.find(':')?;
    let after_colon = &after_key[colon_idx + 1..];
    let q1 = after_colon.find('"')?;
    let rest = &after_colon[q1 + 1..];
    let q2 = rest.find('"')?;
    if q2 == 0 || q2 > 48 {
        return None;
    }
    parse_iso_to_local(&rest[..q2])
}

fn try_quick_extract_json_string(line: &str, quoted_key: &str) -> Option<String> {
    let key_idx = line.find(quoted_key)?;
    let after_key = &line[key_idx + quoted_key.len()..];
    let colon_idx = after_key.find(':')?;
    let after_colon = &after_key[colon_idx + 1..];
    let q1 = after_colon.find('"')?;
    let rest = &after_colon[q1 + 1..];
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i <= 260 {
        if bytes[i] == b'"' && (i == 0 || bytes[i - 1] != b'\\') {
            return Some(rest[..i].replace("\\\\", "\\"));
        }
        i += 1;
    }
    None
}

fn format_thousands(n: i64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) && b != b'-' {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}
