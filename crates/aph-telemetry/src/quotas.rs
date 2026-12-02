//! 实时配额查询适配器集合：
//! 1. `ExternalQuotaProviderService`: 通用外部 JSON CLI 适配器（如 agusage --json / codexbar --json）
//! 2. `ClaudeOAuthQuotaClient`: Claude Code 官方 OAuth 配额（强制经由 claude 席位代理防 IP 串线）
//! 3. `MultiPlatformQuotaClient`: GitHub Copilot / Cursor 只读凭据独立出口配额客户端

use crate::native_reader::open_read_only_sqlite;
use crate::stats::format_window_label;
use aph_core::models::{HubStateDocument, ProjectMetadata};
use aph_core::telemetry_models::{LiveQuotaSnapshot, QuotaWindowDto};
use chrono::{DateTime, Duration as ChronoDuration, FixedOffset, Local, TimeZone, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::Semaphore;

// ==================== 1. ExternalQuotaProviderService ====================

#[derive(Default)]
struct ExternalQuotaState {
    cache: HashMap<String, LiveQuotaSnapshot>,
    last_attempt: HashMap<String, DateTime<FixedOffset>>,
}

/// 通用外部配额 JSON CLI 适配器（默认关闭，仅执行用户显式配置的命令）
pub struct ExternalQuotaProviderService {
    state: Mutex<ExternalQuotaState>,
    refresh_gate: Semaphore,
}

impl Default for ExternalQuotaProviderService {
    fn default() -> Self {
        Self::new()
    }
}

impl ExternalQuotaProviderService {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(ExternalQuotaState::default()),
            refresh_gate: Semaphore::new(1),
        }
    }

    /// 纯内存读取缓存快照，绝不阻塞 HTTP 请求
    pub fn get_cached_snapshots(&self) -> HashMap<String, LiveQuotaSnapshot> {
        self.state
            .lock()
            .map(|g| g.cache.clone())
            .unwrap_or_default()
    }

    /// 按各席位冷却周期（或手动强制）异步刷新所有配置了 ExternalCommand 的席位
    pub async fn refresh_async(&self, doc: &HubStateDocument, force: bool) -> bool {
        let Ok(_permit) = self.refresh_gate.try_acquire() else {
            return false;
        };

        let mut changed = false;
        let cfg = &doc.quota_settings;
        let warn_pct = if cfg.warn_percent <= 0 {
            65
        } else {
            cfg.warn_percent
        }
        .clamp(10, 98);
        let crit_pct = if cfg.critical_percent <= 0 {
            85
        } else {
            cfg.critical_percent
        }
        .clamp(warn_pct + 1, 99);

        let mut active_cmd_seats = HashSet::new();
        let mut to_run: Vec<(String, String, i32)> = Vec::new();
        for (seat_id, rule) in &cfg.seat_rules {
            if let Some(ref cmd) = rule.external_command {
                let trimmed = cmd.trim();
                if !trimmed.is_empty() {
                    active_cmd_seats.insert(seat_id.to_ascii_lowercase());
                    let poll_mins = if rule.external_poll_minutes <= 0 {
                        5
                    } else {
                        rule.external_poll_minutes
                    }
                    .clamp(3, 120);
                    to_run.push((seat_id.clone(), trimmed.to_string(), poll_mins));
                }
            }
        }

        if let Ok(mut st) = self.state.lock() {
            let before = st.cache.len();
            st.cache
                .retain(|k, _| active_cmd_seats.contains(&k.to_ascii_lowercase()));
            st.last_attempt
                .retain(|k, _| active_cmd_seats.contains(&k.to_ascii_lowercase()));
            if st.cache.len() < before {
                changed = true;
            }
        }

        let now = Local::now().fixed_offset();
        for (seat_id, cmd_line, poll_mins) in to_run {
            let key = seat_id.to_ascii_lowercase();
            let skip = if force {
                false
            } else {
                self.state
                    .lock()
                    .ok()
                    .and_then(|st| st.last_attempt.get(&key).copied())
                    .is_some_and(|last| (now - last).num_seconds() < i64::from(poll_mins) * 60)
            };
            if skip {
                continue;
            }

            if let Ok(mut st) = self.state.lock() {
                st.last_attempt.insert(key.clone(), now);
            }
            let snap = Self::execute_command_async(&seat_id, &cmd_line, now, warn_pct, crit_pct).await;
            if let Ok(mut st) = self.state.lock() {
                st.cache.insert(key, snap);
            }
            changed = true;
        }

        changed
    }

    async fn execute_command_async(
        seat_id: &str,
        command_line: &str,
        now: DateTime<FixedOffset>,
        warn_pct: i32,
        crit_pct: i32,
    ) -> LiveQuotaSnapshot {
        let (file_name, args) = Self::split_command_line(command_line);
        if file_name.is_empty() {
            return LiveQuotaSnapshot {
                seat_id: seat_id.to_string(),
                source_kind: "external_cli".to_string(),
                plan_badge: None,
                credits_badge: None,
                windows: Vec::new(),
                fetched_at: now,
                error: Some("外部配额命令为空".to_string()),
            };
        }

        let mut cmd = Command::new(&file_name);
        cmd.args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let mut msg = e.to_string();
                if msg.chars().count() > 80 {
                    msg = msg.chars().take(80).collect::<String>() + "…";
                }
                return LiveQuotaSnapshot {
                    seat_id: seat_id.to_string(),
                    source_kind: "external_cli".to_string(),
                    plan_badge: None,
                    credits_badge: None,
                    windows: Vec::new(),
                    fetched_at: now,
                    error: Some(format!("外部 CLI 不可用: {msg}")),
                };
            }
        };

        let pid = child.id();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let out_task = tokio::spawn(async move {
            match stdout_pipe {
                Some(p) => read_bounded_utf8(p, 256 * 1024).await,
                None => String::new(),
            }
        });
        let err_task = tokio::spawn(async move {
            match stderr_pipe {
                Some(p) => read_bounded_utf8(p, 16 * 1024).await,
                None => String::new(),
            }
        });

        let wait_res = tokio::time::timeout(Duration::from_secs(8), child.wait()).await;
        let status = match wait_res {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                kill_process_tree(pid, &mut child).await;
                let mut msg = e.to_string();
                if msg.chars().count() > 80 {
                    msg = msg.chars().take(80).collect::<String>() + "…";
                }
                return LiveQuotaSnapshot {
                    seat_id: seat_id.to_string(),
                    source_kind: "external_cli".to_string(),
                    plan_badge: None,
                    credits_badge: None,
                    windows: Vec::new(),
                    fetched_at: now,
                    error: Some(format!("外部 CLI 不可用: {msg}")),
                };
            }
            Err(_) => {
                kill_process_tree(pid, &mut child).await;
                return LiveQuotaSnapshot {
                    seat_id: seat_id.to_string(),
                    source_kind: "external_cli".to_string(),
                    plan_badge: None,
                    credits_badge: None,
                    windows: Vec::new(),
                    fetched_at: now,
                    error: Some("外部 CLI 执行超时 (8s)".to_string()),
                };
            }
        };

        let stdout = out_task.await.unwrap_or_default();
        let stderr = err_task.await.unwrap_or_default();

        if !status.success() {
            let code = status.code().unwrap_or(-1);
            let mut brief = stderr
                .trim()
                .lines()
                .next()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("退出码 {code}"));
            if brief.chars().count() > 80 {
                brief = brief.chars().take(80).collect::<String>() + "…";
            }
            return LiveQuotaSnapshot {
                seat_id: seat_id.to_string(),
                source_kind: "external_cli".to_string(),
                plan_badge: None,
                credits_badge: None,
                windows: Vec::new(),
                fetched_at: now,
                error: Some(format!("外部 CLI 失败 ({brief})")),
            };
        }

        match Self::parse_external_quota_json(&stdout, seat_id, now, warn_pct, crit_pct) {
            Some(parsed) if !parsed.windows.is_empty() => parsed,
            _ => LiveQuotaSnapshot {
                seat_id: seat_id.to_string(),
                source_kind: "external_cli".to_string(),
                plan_badge: None,
                credits_badge: None,
                windows: Vec::new(),
                fetched_at: now,
                error: Some("外部 CLI 输出未包含有效配额字段".to_string()),
            },
        }
    }

    /// 拆分带引号的可执行文件路径与参数，绝不经由 shell 解释器执行
    pub fn split_command_line(command_line: &str) -> (String, Vec<String>) {
        let mut tokens = Vec::new();
        let mut current = String::new();
        let mut in_quotes = false;
        let mut quote_char = '\0';

        for ch in command_line.trim().chars() {
            if in_quotes {
                if ch == quote_char {
                    in_quotes = false;
                } else {
                    current.push(ch);
                }
            } else if ch == '"' || ch == '\'' {
                in_quotes = true;
                quote_char = ch;
            } else if ch.is_whitespace() {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            } else {
                current.push(ch);
            }
        }
        if !current.is_empty() {
            tokens.push(current);
        }

        if tokens.is_empty() {
            return (String::new(), Vec::new());
        }
        let file = tokens.remove(0);
        (file, tokens)
    }

    /// 通用多格式 JSON 配额解析器：兼容标准契约、agusage --json 与 codexbar --json
    pub fn parse_external_quota_json(
        json: &str,
        seat_id: &str,
        now: DateTime<FixedOffset>,
        warn_pct: i32,
        crit_pct: i32,
    ) -> Option<LiveQuotaSnapshot> {
        if json.trim().is_empty() {
            return None;
        }
        let root = try_parse_json_skipping_log_noise(json)?;
        let mut plan_badge: Option<String> = None;
        let mut credits_badge: Option<String> = None;
        let mut raw_windows: Vec<QuotaWindowDto> = Vec::new();

        if let Some(arr) = root.as_array() {
            extract_window_array(arr, &mut raw_windows, now, warn_pct, crit_pct);
        } else if root.is_object() {
            plan_badge = get_str(&root, "plan")
                .or_else(|| get_str(&root, "planType"))
                .or_else(|| get_str(&root, "plan_type"))
                .or_else(|| get_str(&root, "tier"))
                .map(|s| s.to_ascii_uppercase());

            if let Some(cred) = get_f64(&root, "credits").filter(|&c| c > 0.0) {
                credits_badge = Some(format!("Credits {}", format_int_thousands(cred.round() as i64)));
            } else if let Some(cred2) = get_f64(&root, "creditsBalance").filter(|&c| c > 0.0) {
                credits_badge = Some(format!("Credits {}", format_int_thousands(cred2.round() as i64)));
            }

            for arr_name in ["windows", "quotas", "models", "pools", "buckets", "items"] {
                if let Some(arr) = root.get(arr_name).and_then(|v| v.as_array()) {
                    extract_window_array(arr, &mut raw_windows, now, warn_pct, crit_pct);
                }
            }

            for (prop, label, mins) in [
                ("five_hour", "5h 窗口", 300),
                ("session", "5h 窗口", 300),
                ("primary", "主额度", 300),
                ("daily", "日额度", 1440),
                ("seven_day", "周额度", 10080),
                ("weekly", "周额度", 10080),
                ("secondary", "周额度", 10080),
            ] {
                if let Some(obj) = root.get(prop).filter(|v| v.is_object()) {
                    let idx = raw_windows.len();
                    if let Some(w) =
                        try_parse_window_object(obj, Some(label), mins, idx, now, warn_pct, crit_pct)
                    {
                        raw_windows.push(w);
                    }
                }
            }

            if raw_windows.is_empty() {
                if let Some(single) =
                    try_parse_window_object(&root, Some("实时额度"), 0, 0, now, warn_pct, crit_pct)
                {
                    raw_windows.push(single);
                }
            }
        }

        if raw_windows.is_empty() {
            return None;
        }

        // 同名标签去重保留已用百分比最高者，最多保留 3 条
        let mut by_label: HashMap<String, QuotaWindowDto> = HashMap::new();
        for w in raw_windows {
            let key = w.label.to_ascii_lowercase();
            let replace = by_label.get(&key).is_none_or(|e| {
                w.used_percent.unwrap_or(-1.0) > e.used_percent.unwrap_or(-1.0)
            });
            if replace {
                by_label.insert(key, w);
            }
        }
        let mut deduped: Vec<QuotaWindowDto> = by_label.into_values().collect();
        deduped.sort_by(|a, b| {
            b.used_percent
                .unwrap_or(-1.0)
                .partial_cmp(&a.used_percent.unwrap_or(-1.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        deduped.truncate(3);

        Some(LiveQuotaSnapshot {
            seat_id: seat_id.to_string(),
            source_kind: "external_cli".to_string(),
            plan_badge: Some(plan_badge.unwrap_or_else(|| "CLI 实时".to_string())),
            credits_badge,
            windows: deduped,
            fetched_at: now,
            error: None,
        })
    }
}

fn extract_window_array(
    arr: &[Value],
    target: &mut Vec<QuotaWindowDto>,
    now: DateTime<FixedOffset>,
    warn_pct: i32,
    crit_pct: i32,
) {
    for (idx, item) in arr.iter().enumerate() {
        if !item.is_object() {
            continue;
        }
        if let Some(w) = try_parse_window_object(item, None, 0, idx, now, warn_pct, crit_pct) {
            target.push(w);
        }
    }
}

fn try_parse_window_object(
    obj: &Value,
    default_label: Option<&str>,
    default_window_mins: i32,
    index: usize,
    now: DateTime<FixedOffset>,
    warn_pct: i32,
    crit_pct: i32,
) -> Option<QuotaWindowDto> {
    let used_pct = if let Some(up) = get_f64(obj, "usedPercent").or_else(|| get_f64(obj, "used_percent")) {
        Some(up)
    } else if let Some(util) = get_f64(obj, "utilization") {
        // 兼容 0~1 小数与 0~100 百分比
        Some(if util > 0.0 && util <= 1.0 {
            util * 100.0
        } else {
            util
        })
    } else if let Some(rf) =
        get_f64(obj, "remainingFraction").or_else(|| get_f64(obj, "remaining_fraction"))
    {
        let frac = if rf > 1.0 { rf / 100.0 } else { rf };
        Some((1.0 - frac.clamp(0.0, 1.0)) * 100.0)
    } else if let Some(rp) =
        get_f64(obj, "remainingPercent").or_else(|| get_f64(obj, "remaining_percent"))
    {
        Some(100.0 - rp.clamp(0.0, 100.0))
    } else if let Some(qi) = obj.get("quotaInfo").filter(|v| v.is_object()) {
        get_f64(qi, "remainingFraction").map(|qrf| (1.0 - qrf.clamp(0.0, 1.0)) * 100.0)
    } else {
        None
    }?;

    let mut resets_at = get_datetime(obj, "resetsAt")
        .or_else(|| get_datetime(obj, "resets_at"))
        .or_else(|| get_datetime(obj, "resetTime"))
        .or_else(|| get_datetime(obj, "reset_at"));
    if resets_at.is_none() {
        if let Some(qi) = obj.get("quotaInfo").filter(|v| v.is_object()) {
            resets_at = get_datetime(qi, "resetTime").or_else(|| get_datetime(qi, "resetsAt"));
        }
    }

    let win_mins = get_f64(obj, "windowMinutes")
        .or_else(|| get_f64(obj, "window_minutes"))
        .map(|w| w.round() as i32)
        .unwrap_or(default_window_mins);

    let label = get_str(obj, "label")
        .or_else(|| get_str(obj, "name"))
        .or_else(|| get_str(obj, "model"))
        .or_else(|| get_str(obj, "pool"))
        .or_else(|| default_label.map(|s| s.to_string()))
        .unwrap_or_else(|| {
            if win_mins > 0 {
                format_window_label(win_mins)
            } else {
                format!("配额 #{}", index + 1)
            }
        });

    let expired = resets_at.is_some_and(|r| r <= now);
    let effective_used = if expired {
        0.0
    } else {
        round1(used_pct).clamp(0.0, 100.0)
    };
    let effective_remaining = round1(100.0 - effective_used).clamp(0.0, 100.0);

    let countdown = match resets_at {
        Some(_) if expired => "新周期已重置".to_string(),
        Some(r) => format_countdown(r, now),
        None => "实时配额".to_string(),
    };

    let tone = if effective_used >= crit_pct as f64 {
        "critical"
    } else if effective_used >= warn_pct as f64 {
        "warn"
    } else {
        "ok"
    };

    Some(QuotaWindowDto {
        key: format!("ext-{index}-{label}"),
        label,
        window_minutes: win_mins,
        used_percent: Some(effective_used),
        used_display: format!(
            "已用 {}% · 剩 {}%",
            fmt_pct(effective_used),
            fmt_pct(effective_remaining)
        ),
        sub_display: Some(countdown),
        resets_at,
        is_native_server_percent: true,
        tone: tone.to_string(),
    })
}

fn try_parse_json_skipping_log_noise(raw: &str) -> Option<Value> {
    let bytes = raw.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        let rel = raw[idx..].find(['{', '['])?;
        let next = idx + rel;
        let slice = raw[next..].trim();
        if let Ok(v) = serde_json::from_str::<Value>(slice) {
            return Some(v);
        }
        idx = next + 1;
    }
    None
}

// ==================== 2. ClaudeOAuthQuotaClient ====================

struct ClaudeOAuthState {
    cached: Option<LiveQuotaSnapshot>,
    last_attempt: Option<DateTime<FixedOffset>>,
    cooldown_until: Option<DateTime<FixedOffset>>,
    consecutive_429: i32,
}

/// Claude Code 官方 OAuth 实时配额查询客户端（默认关闭，强制走 claude 席位独立出口）
pub struct ClaudeOAuthQuotaClient {
    state: Mutex<ClaudeOAuthState>,
    refresh_gate: Semaphore,
}

impl Default for ClaudeOAuthQuotaClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeOAuthQuotaClient {
    const USAGE_ENDPOINT: &'static str = "https://api.anthropic.com/api/oauth/usage";

    pub fn new() -> Self {
        Self {
            state: Mutex::new(ClaudeOAuthState {
                cached: None,
                last_attempt: None,
                cooldown_until: None,
                consecutive_429: 0,
            }),
            refresh_gate: Semaphore::new(1),
        }
    }

    pub fn get_cached_snapshot(&self) -> Option<LiveQuotaSnapshot> {
        self.state.lock().ok().and_then(|g| g.cached.clone())
    }

    pub async fn refresh_async(&self, doc: &HubStateDocument, force: bool) -> bool {
        let cfg = &doc.quota_settings;
        if !cfg.enable_claude_oauth_quota {
            if let Ok(mut st) = self.state.lock() {
                if st.cached.is_some() {
                    st.cached = None;
                    return true;
                }
            }
            return false;
        }

        let Ok(_permit) = self.refresh_gate.try_acquire() else {
            return false;
        };

        let now = Local::now().fixed_offset();
        let poll_mins = if cfg.claude_oauth_poll_minutes <= 0 {
            5
        } else {
            cfg.claude_oauth_poll_minutes
        }
        .clamp(5, 120);
        let warn_pct = if cfg.warn_percent <= 0 {
            65
        } else {
            cfg.warn_percent
        }
        .clamp(10, 98);
        let crit_pct = if cfg.critical_percent <= 0 {
            85
        } else {
            cfg.critical_percent
        }
        .clamp(warn_pct + 1, 99);

        {
            let Ok(mut st) = self.state.lock() else {
                return false;
            };
            if st.cooldown_until.is_some_and(|cd| now < cd) {
                return false;
            }
            if !force
                && st
                    .last_attempt
                    .is_some_and(|last| (now - last).num_seconds() < i64::from(poll_mins) * 60)
            {
                return false;
            }
            st.last_attempt = Some(now);
        }

        let claude_seat = doc
            .seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case("claude"));
        let Some(seat) = claude_seat.filter(|s| s.enabled && s.local_port > 0) else {
            self.set_snapshot(LiveQuotaSnapshot {
                seat_id: "claude".to_string(),
                source_kind: "oauth_api".to_string(),
                plan_badge: None,
                credits_badge: None,
                windows: Vec::new(),
                fetched_at: now,
                error: Some("请先启用 Claude 席位独立出口后再使用 OAuth 配额".to_string()),
            });
            return true;
        };

        let Some(token) = Self::try_read_local_claude_access_token(None) else {
            self.set_snapshot(LiveQuotaSnapshot {
                seat_id: "claude".to_string(),
                source_kind: "oauth_api".to_string(),
                plan_badge: None,
                credits_badge: None,
                windows: Vec::new(),
                fetched_at: now,
                error: Some("未检测到本地 Claude OAuth 凭据 (.credentials.json)".to_string()),
            });
            return true;
        };

        let Ok(client) = build_seat_proxy_client(seat.local_port, Duration::from_secs(8)) else {
            return false;
        };

        let resp = match client
            .get(Self::USAGE_ENDPOINT)
            .bearer_auth(token)
            .header("Accept", "application/json")
            .header("anthropic-beta", "oauth-2025-04-20")
            .header("User-Agent", "claude-code/1.0")
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => {
                self.set_snapshot(LiveQuotaSnapshot {
                    seat_id: "claude".to_string(),
                    source_kind: "oauth_api".to_string(),
                    plan_badge: None,
                    credits_badge: None,
                    windows: Vec::new(),
                    fetched_at: Local::now().fixed_offset(),
                    error: Some("经由 Claude 独立出口查询 OAuth 配额超时或网络不可达".to_string()),
                });
                return true;
            }
        };

        let status = resp.status().as_u16();
        if status == 429 {
            let backoff_mins = if let Ok(mut st) = self.state.lock() {
                st.consecutive_429 += 1;
                let mins = if st.consecutive_429 >= 2 { 30 } else { 15 };
                st.cooldown_until = Some(now + ChronoDuration::minutes(mins));
                mins
            } else {
                15
            };
            self.set_snapshot(LiveQuotaSnapshot {
                seat_id: "claude".to_string(),
                source_kind: "oauth_api".to_string(),
                plan_badge: None,
                credits_badge: None,
                windows: Vec::new(),
                fetched_at: now,
                error: Some(format!(
                    "OAuth 触发 429 限流，已自动冷却 {backoff_mins}m（回退本地统计）"
                )),
            });
            return true;
        }

        if status == 401 || status == 403 {
            if let Ok(mut st) = self.state.lock() {
                st.cooldown_until = Some(now + ChronoDuration::minutes(60));
            }
            self.set_snapshot(LiveQuotaSnapshot {
                seat_id: "claude".to_string(),
                source_kind: "oauth_api".to_string(),
                plan_badge: None,
                credits_badge: None,
                windows: Vec::new(),
                fetched_at: now,
                error: Some("Claude OAuth 凭据已过期，请执行 claude login 重新登录".to_string()),
            });
            return true;
        }

        if !(200..300).contains(&status) {
            self.set_snapshot(LiveQuotaSnapshot {
                seat_id: "claude".to_string(),
                source_kind: "oauth_api".to_string(),
                plan_badge: None,
                credits_badge: None,
                windows: Vec::new(),
                fetched_at: now,
                error: Some(format!("OAuth 配额查询失败 (HTTP {status})")),
            });
            return true;
        }

        let body = resp.text().await.unwrap_or_default();
        match Self::parse_claude_oauth_usage_json(&body, now, warn_pct, crit_pct) {
            Some(parsed) if !parsed.windows.is_empty() => {
                if let Ok(mut st) = self.state.lock() {
                    st.consecutive_429 = 0;
                    st.cooldown_until = None;
                }
                self.set_snapshot(parsed);
            }
            _ => {
                self.set_snapshot(LiveQuotaSnapshot {
                    seat_id: "claude".to_string(),
                    source_kind: "oauth_api".to_string(),
                    plan_badge: None,
                    credits_badge: None,
                    windows: Vec::new(),
                    fetched_at: now,
                    error: Some("OAuth 返回内容未包含有效配额窗口".to_string()),
                });
            }
        }
        true
    }

    fn set_snapshot(&self, snap: LiveQuotaSnapshot) {
        if let Ok(mut st) = self.state.lock() {
            st.cached = Some(snap);
        }
    }

    /// 只读加载本机 Claude CLI 凭据文件（不落盘、不打印）
    pub fn try_read_local_claude_access_token(custom_config_dir: Option<&PathBuf>) -> Option<String> {
        let mut dirs_list: Vec<PathBuf> = Vec::new();
        if let Some(d) = custom_config_dir {
            dirs_list.push(d.clone());
        }
        if let Ok(env_dir) = std::env::var("CLAUDE_CONFIG_DIR") {
            if !env_dir.trim().is_empty() {
                dirs_list.push(PathBuf::from(env_dir));
            }
        }
        if let Some(home) = dirs::home_dir() {
            dirs_list.push(home.join(".claude"));
        }

        let mut seen = HashSet::new();
        for dir in dirs_list {
            let key = dir.to_string_lossy().to_ascii_lowercase();
            if !seen.insert(key) {
                continue;
            }
            let cred_path = dir.join(".credentials.json");
            let Ok(raw) = fs::read_to_string(&cred_path) else {
                continue;
            };
            let Ok(root) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            if let Some(oauth) = root.get("claudeAiOauth").filter(|v| v.is_object()) {
                if let Some(t) = get_str(oauth, "accessToken").or_else(|| get_str(oauth, "access_token"))
                {
                    return Some(t);
                }
            }
            if let Some(t) = get_str(&root, "accessToken").or_else(|| get_str(&root, "access_token"))
            {
                return Some(t);
            }
        }
        None
    }

    /// 解析 Anthropic `/api/oauth/usage` 返回 JSON
    pub fn parse_claude_oauth_usage_json(
        json: &str,
        now: DateTime<FixedOffset>,
        warn_pct: i32,
        crit_pct: i32,
    ) -> Option<LiveQuotaSnapshot> {
        if json.trim().is_empty() {
            return None;
        }
        let root = serde_json::from_str::<Value>(json).ok()?;
        if !root.is_object() {
            return None;
        }

        let mut windows = Vec::new();
        add_claude_bucket(&root, "five_hour", "5h 会话块", 300, &mut windows, now, warn_pct, crit_pct);
        add_claude_bucket(&root, "seven_day", "周额度", 10080, &mut windows, now, warn_pct, crit_pct);
        if windows.len() < 2 {
            add_claude_bucket(
                &root,
                "seven_day_sonnet",
                "Sonnet 周额度",
                10080,
                &mut windows,
                now,
                warn_pct,
                crit_pct,
            );
        }
        if windows.len() < 2 {
            add_claude_bucket(
                &root,
                "seven_day_opus",
                "Opus 周额度",
                10080,
                &mut windows,
                now,
                warn_pct,
                crit_pct,
            );
        }

        if windows.is_empty() {
            return None;
        }

        Some(LiveQuotaSnapshot {
            seat_id: "claude".to_string(),
            source_kind: "oauth_api".to_string(),
            plan_badge: Some("OAuth 实时".to_string()),
            credits_badge: None,
            windows,
            fetched_at: now,
            error: None,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn add_claude_bucket(
    root: &Value,
    prop: &str,
    label: &str,
    window_minutes: i32,
    target: &mut Vec<QuotaWindowDto>,
    now: DateTime<FixedOffset>,
    warn_pct: i32,
    crit_pct: i32,
) {
    let Some(obj) = root.get(prop).filter(|v| v.is_object()) else {
        return;
    };
    let Some(raw_util) = obj.get("utilization").and_then(|v| v.as_f64()) else {
        return;
    };
    let resets_at = get_datetime(obj, "resets_at");
    let expired = resets_at.is_some_and(|r| r <= now);
    let used_pct = if expired {
        0.0
    } else {
        round1(raw_util).clamp(0.0, 100.0)
    };
    let rem_pct = round1(100.0 - used_pct).clamp(0.0, 100.0);
    let sub = match resets_at {
        Some(_) if expired => "新周期已重置".to_string(),
        Some(r) => format_countdown(r, now),
        None => "OAuth 实时配额".to_string(),
    };
    let tone = if used_pct >= crit_pct as f64 {
        "critical"
    } else if used_pct >= warn_pct as f64 {
        "warn"
    } else {
        "ok"
    };

    target.push(QuotaWindowDto {
        key: format!("claude-oauth-{prop}"),
        label: label.to_string(),
        window_minutes,
        used_percent: Some(used_pct),
        used_display: format!("已用 {}% · 剩 {}%", fmt_pct(used_pct), fmt_pct(rem_pct)),
        sub_display: Some(sub),
        resets_at,
        is_native_server_percent: true,
        tone: tone.to_string(),
    });
}

// ==================== 3. MultiPlatformQuotaClient ====================

#[derive(Default)]
struct MultiPlatformState {
    cache: HashMap<String, LiveQuotaSnapshot>,
    last_attempt: HashMap<String, DateTime<FixedOffset>>,
    cooldown_until: HashMap<String, DateTime<FixedOffset>>,
    consecutive_429: HashMap<String, i32>,
}

/// 多平台只读独立出口实时配额客户端（GitHub Copilot / Cursor）
pub struct MultiPlatformQuotaClient {
    state: Mutex<MultiPlatformState>,
    gate: Semaphore,
}

impl Default for MultiPlatformQuotaClient {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiPlatformQuotaClient {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(MultiPlatformState::default()),
            gate: Semaphore::new(1),
        }
    }

    pub fn get_cached_snapshots(&self) -> HashMap<String, LiveQuotaSnapshot> {
        self.state
            .lock()
            .map(|g| g.cache.clone())
            .unwrap_or_default()
    }

    pub async fn refresh_async(&self, doc: &HubStateDocument, force: bool) -> bool {
        let cfg = &doc.quota_settings;
        let mut changed = false;

        if let Ok(mut st) = self.state.lock() {
            if !cfg.enable_copilot_quota && st.cache.remove("vscode-copilot").is_some() {
                changed = true;
            }
            if !cfg.enable_cursor_quota && st.cache.remove("cursor").is_some() {
                changed = true;
            }
        }
        let codex_seat_enabled = doc.seats.iter().any(|s| {
            (s.id.eq_ignore_ascii_case("chatgpt") || s.id.eq_ignore_ascii_case("codex"))
                && s.enabled
                && s.local_port > 0
        });
        let has_codex_auth = codex_seat_enabled && try_read_local_codex_auth().is_some();
        if !cfg.enable_copilot_quota && !cfg.enable_cursor_quota && !has_codex_auth {
            return changed;
        }
        let Ok(_permit) = self.gate.try_acquire() else {
            return changed;
        };

        let now = Local::now().fixed_offset();
        let poll_min = if cfg.claude_oauth_poll_minutes <= 0 {
            5
        } else {
            cfg.claude_oauth_poll_minutes
        }
        .clamp(5, 120);
        let warn_pct = if cfg.warn_percent <= 0 {
            65
        } else {
            cfg.warn_percent
        }
        .clamp(10, 98);
        let crit_pct = if cfg.critical_percent <= 0 {
            85
        } else {
            cfg.critical_percent
        }
        .clamp(warn_pct + 1, 99);

        if cfg.enable_copilot_quota && self.should_refresh("vscode-copilot", now, poll_min, force) {
            changed |= self.refresh_copilot_async(doc, now, warn_pct, crit_pct).await;
        }
        if cfg.enable_cursor_quota && self.should_refresh("cursor", now, poll_min, force) {
            changed |= self.refresh_cursor_async(doc, now, warn_pct, crit_pct).await;
        }
        if has_codex_auth && self.should_refresh("chatgpt", now, poll_min, force) {
            changed |= self.refresh_codex_async(doc, now, warn_pct, crit_pct).await;
        }

        changed
    }

    fn should_refresh(
        &self,
        seat_id: &str,
        now: DateTime<FixedOffset>,
        poll_min: i32,
        force: bool,
    ) -> bool {
        let Ok(mut st) = self.state.lock() else {
            return false;
        };
        if st.cooldown_until.get(seat_id).is_some_and(|&cd| now < cd) {
            return false;
        }
        if !force
            && st
                .last_attempt
                .get(seat_id)
                .is_some_and(|&last| (now - last).num_seconds() < i64::from(poll_min) * 60)
        {
            return false;
        }
        st.last_attempt.insert(seat_id.to_string(), now);
        true
    }

    async fn refresh_copilot_async(
        &self,
        doc: &HubStateDocument,
        now: DateTime<FixedOffset>,
        warn_pct: i32,
        crit_pct: i32,
    ) -> bool {
        const SEAT_ID: &str = "vscode-copilot";
        let seat = doc
            .seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(SEAT_ID))
            .filter(|s| s.enabled && s.local_port > 0);
        let Some(seat) = seat else {
            self.set_snap(
                SEAT_ID,
                error_snap(SEAT_ID, now, "请先启用 VS Code Copilot 席位独立出口"),
            );
            return true;
        };

        let Some(token) = try_read_local_copilot_token() else {
            self.set_snap(
                SEAT_ID,
                error_snap(SEAT_ID, now, "未检测到本机 GitHub Copilot 登录凭据 (hosts.json)"),
            );
            return true;
        };

        let Ok(http) = build_seat_proxy_client(seat.local_port, Duration::from_secs(10)) else {
            return false;
        };
        let resp = match http
            .get("https://api.github.com/copilot_internal/user")
            .header("Authorization", format!("token {token}"))
            .header("Accept", "application/json")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                self.set_snap(
                    SEAT_ID,
                    error_snap(SEAT_ID, now, &format!("Copilot 独立出口查询失败：{e}")),
                );
                return true;
            }
        };

        let status = resp.status().as_u16();
        if status == 429 {
            self.apply_backoff(SEAT_ID, now, "GitHub Copilot 配额接口限流 (429)，已自动退避冷却");
            return true;
        }
        if !(200..300).contains(&status) {
            self.set_snap(
                SEAT_ID,
                error_snap(SEAT_ID, now, &format!("Copilot 配额返回 HTTP {status}")),
            );
            return true;
        }
        let body = resp.text().await.unwrap_or_default();
        if let Some(parsed) = Self::parse_copilot_quota_json(&body, now, warn_pct, crit_pct) {
            self.clear_backoff(SEAT_ID);
            self.set_snap(SEAT_ID, parsed);
            return true;
        }
        false
    }

    async fn refresh_cursor_async(
        &self,
        doc: &HubStateDocument,
        now: DateTime<FixedOffset>,
        warn_pct: i32,
        crit_pct: i32,
    ) -> bool {
        const SEAT_ID: &str = "cursor";
        let seat = doc
            .seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(SEAT_ID))
            .filter(|s| s.enabled && s.local_port > 0);
        let Some(seat) = seat else {
            self.set_snap(SEAT_ID, error_snap(SEAT_ID, now, "请先启用 Cursor 席位独立出口"));
            return true;
        };

        let Some(token) = try_read_local_cursor_access_token() else {
            self.set_snap(
                SEAT_ID,
                error_snap(SEAT_ID, now, "未检测到本机 Cursor 登录凭据 (state.vscdb)"),
            );
            return true;
        };

        let Ok(http) = build_seat_proxy_client(seat.local_port, Duration::from_secs(10)) else {
            return false;
        };
        let resp = match http
            .get("https://www.cursor.com/api/usage")
            .bearer_auth(token)
            .header("Accept", "application/json")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                self.set_snap(
                    SEAT_ID,
                    error_snap(SEAT_ID, now, &format!("Cursor 独立出口查询失败：{e}")),
                );
                return true;
            }
        };

        let status = resp.status().as_u16();
        if status == 429 {
            self.apply_backoff(SEAT_ID, now, "Cursor 配额接口限流 (429)，已自动退避冷却");
            return true;
        }
        if !(200..300).contains(&status) {
            self.set_snap(
                SEAT_ID,
                error_snap(SEAT_ID, now, &format!("Cursor 配额返回 HTTP {status}")),
            );
            return true;
        }
        let body = resp.text().await.unwrap_or_default();
        if let Some(parsed) = Self::parse_cursor_usage_json(&body, now, warn_pct, crit_pct) {
            self.clear_backoff(SEAT_ID);
            self.set_snap(SEAT_ID, parsed);
            return true;
        }
        false
    }

    /// 对标 cockpit-tools：经 chatgpt 席位独立出口直连 chatgpt.com/backend-api/wham/usage 拉取官方 5h / 7d 配额
    async fn refresh_codex_async(
        &self,
        doc: &HubStateDocument,
        now: DateTime<FixedOffset>,
        warn_pct: i32,
        crit_pct: i32,
    ) -> bool {
        const SEAT_ID: &str = "chatgpt";
        let seat = doc
            .seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case("chatgpt") || s.id.eq_ignore_ascii_case("codex"))
            .filter(|s| s.enabled && s.local_port > 0);
        let Some(seat) = seat else {
            return false;
        };
        let Some((access_token, account_id)) = try_read_local_codex_auth() else {
            return false;
        };
        let Ok(http) = build_seat_proxy_client(seat.local_port, Duration::from_secs(10)) else {
            return false;
        };

        let mut req = http
            .get("https://chatgpt.com/backend-api/wham/usage")
            .bearer_auth(access_token)
            .header("Accept", "application/json");
        if let Some(acc_id) = account_id.as_deref().filter(|s| !s.trim().is_empty()) {
            req = req.header("ChatGPT-Account-Id", acc_id);
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(_) => return false,
        };
        let status = resp.status().as_u16();
        if status == 429 {
            self.apply_backoff(SEAT_ID, now, "Codex 配额接口限流 (429)，已自动退避冷却");
            return true;
        }
        if !(200..300).contains(&status) {
            return false;
        }
        let body = resp.text().await.unwrap_or_default();
        if let Some(parsed) = Self::parse_codex_wham_usage_json(&body, now, warn_pct, crit_pct) {
            self.clear_backoff(SEAT_ID);
            self.set_snap(SEAT_ID, parsed);
            return true;
        }
        false
    }

    pub fn parse_codex_wham_usage_json(
        json: &str,
        now: DateTime<FixedOffset>,
        warn_pct: i32,
        crit_pct: i32,
    ) -> Option<LiveQuotaSnapshot> {
        if json.trim().is_empty() {
            return None;
        }
        let root = serde_json::from_str::<Value>(json).ok()?;
        let plan_badge = get_str(&root, "plan_type").map(|s| s.to_ascii_uppercase());

        let parse_win = |win: &Value, key: &str, default_mins: i32| -> Option<QuotaWindowDto> {
            let used = get_f64(win, "used_percent")?.clamp(0.0, 100.0);
            let rem = round1((100.0 - used).clamp(0.0, 100.0));
            let window_secs = win
                .get("limit_window_seconds")
                .and_then(|v| v.as_i64())
                .filter(|&s| s > 0);
            let window_mins = window_secs
                .map(|s| ((s + 59) / 60) as i32)
                .unwrap_or(default_mins);
            let resets_at = get_datetime(win, "reset_at").or_else(|| {
                win.get("reset_after_seconds")
                    .and_then(|v| v.as_i64())
                    .filter(|&s| s >= 0)
                    .map(|s| now + ChronoDuration::seconds(s))
            });
            let label = format_window_label(window_mins);
            let tone = if used >= crit_pct as f64 {
                "critical"
            } else if used >= warn_pct as f64 {
                "warn"
            } else {
                "ok"
            };
            Some(QuotaWindowDto {
                key: key.to_string(),
                label,
                window_minutes: window_mins,
                used_percent: Some(round1(used)),
                used_display: format!("余 {}%", fmt_pct(rem)),
                sub_display: resets_at.map(|r| format_countdown(r, now)),
                resets_at,
                is_native_server_percent: true,
                tone: tone.to_string(),
            })
        };

        let mut windows = Vec::new();
        if let Some(rl) = root.get("rate_limit").filter(|v| v.is_object()) {
            if let Some(pw) = rl.get("primary_window").filter(|v| v.is_object()) {
                if let Some(dto) = parse_win(pw, "codex-5h", 300) {
                    windows.push(dto);
                }
            }
            if let Some(sw) = rl.get("secondary_window").filter(|v| v.is_object()) {
                if let Some(dto) = parse_win(sw, "codex-7d", 10080) {
                    windows.push(dto);
                }
            }
        }
        if windows.is_empty() {
            return None;
        }

        let credits_badge = root
            .get("code_review_rate_limit")
            .and_then(|v| v.get("primary_window"))
            .and_then(|w| get_f64(w, "used_percent"))
            .map(|u| {
                let rem = (100.0 - u.clamp(0.0, 100.0)).round() as i32;
                format!("Code Review {rem}%")
            });

        Some(LiveQuotaSnapshot {
            seat_id: "chatgpt".to_string(),
            source_kind: "oauth_api".to_string(),
            plan_badge,
            credits_badge,
            windows,
            fetched_at: now,
            error: None,
        })
    }

    pub fn parse_copilot_quota_json(
        json: &str,
        now: DateTime<FixedOffset>,
        warn_pct: i32,
        crit_pct: i32,
    ) -> Option<LiveQuotaSnapshot> {
        if json.trim().is_empty() {
            return None;
        }
        let root = serde_json::from_str::<Value>(json).ok()?;
        let plan = get_str(&root, "copilot_plan")
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| "COPILOT".to_string());
        let reset_at = get_datetime(&root, "quota_reset_date_utc");

        let mut windows = Vec::new();
        if let Some(qs) = root.get("quota_snapshots").filter(|v| v.is_object()) {
            for (prop, label) in [
                ("premium_interactions", "高级对话额度"),
                ("chat", "Chat 对话"),
                ("completions", "代码补全"),
            ] {
                if let Some(el) = qs.get(prop).filter(|v| v.is_object()) {
                    let unlimited = el
                        .get("unlimited")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if unlimited {
                        windows.push(QuotaWindowDto {
                            key: format!("copilot-{prop}"),
                            label: label.to_string(),
                            window_minutes: 43200,
                            used_percent: Some(0.0),
                            used_display: "无限制".to_string(),
                            sub_display: Some("Unlimited".to_string()),
                            resets_at: None,
                            is_native_server_percent: true,
                            tone: "ok".to_string(),
                        });
                    } else if let Some(pr) = el.get("percent_remaining").and_then(|v| v.as_f64()) {
                        let rem = pr.clamp(0.0, 100.0);
                        let used = round1(100.0 - rem);
                        let sub = reset_at.filter(|&r| r > now).map(|r| {
                            let days = ((r - now).num_seconds() as f64 / 86400.0).ceil() as i64;
                            format!("{days} 天后重置")
                        });
                        let tone = if used >= crit_pct as f64 {
                            "critical"
                        } else if used >= warn_pct as f64 {
                            "warn"
                        } else {
                            "ok"
                        };
                        windows.push(QuotaWindowDto {
                            key: format!("copilot-{prop}"),
                            label: label.to_string(),
                            window_minutes: 43200,
                            used_percent: Some(used),
                            used_display: format!("已用 {}% · 剩 {}%", fmt_pct(used), fmt_pct(rem)),
                            sub_display: sub,
                            resets_at: reset_at,
                            is_native_server_percent: true,
                            tone: tone.to_string(),
                        });
                    }
                }
            }
        }

        if windows.is_empty() {
            return None;
        }
        windows.truncate(2);
        Some(LiveQuotaSnapshot {
            seat_id: "vscode-copilot".to_string(),
            source_kind: "oauth_api".to_string(),
            plan_badge: Some(plan),
            credits_badge: None,
            windows,
            fetched_at: now,
            error: None,
        })
    }

    pub fn parse_cursor_usage_json(
        json: &str,
        now: DateTime<FixedOffset>,
        warn_pct: i32,
        crit_pct: i32,
    ) -> Option<LiveQuotaSnapshot> {
        if json.trim().is_empty() {
            return None;
        }
        let root = serde_json::from_str::<Value>(json).ok()?;
        let obj = root.as_object()?;
        let mut windows = Vec::new();

        for (k, v) in obj {
            if !v.is_object() {
                continue;
            }
            let Some(used_req) = v.get("numRequests").and_then(|x| x.as_f64()) else {
                continue;
            };
            let max_req = v
                .get("maxRequestUsage")
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0);
            if max_req <= 0.0 {
                continue;
            }
            let pct = round1((used_req * 100.0 / max_req).clamp(0.0, 100.0));
            let label = if k.to_ascii_lowercase().contains("gpt-4") {
                "快速高级请求".to_string()
            } else {
                k.clone()
            };
            let tone = if pct >= crit_pct as f64 {
                "critical"
            } else if pct >= warn_pct as f64 {
                "warn"
            } else {
                "ok"
            };
            windows.push(QuotaWindowDto {
                key: format!("cursor-{k}"),
                label,
                window_minutes: 43200,
                used_percent: Some(pct),
                used_display: format!("{} / {} ({}%)", fmt_num(used_req), fmt_num(max_req), fmt_pct(pct)),
                sub_display: Some(format!("剩 {} 次", fmt_num((max_req - used_req).max(0.0)))),
                resets_at: None,
                is_native_server_percent: true,
                tone: tone.to_string(),
            });
        }

        if windows.is_empty() {
            return None;
        }
        windows.truncate(2);
        Some(LiveQuotaSnapshot {
            seat_id: "cursor".to_string(),
            source_kind: "oauth_api".to_string(),
            plan_badge: Some("CURSOR".to_string()),
            credits_badge: None,
            windows,
            fetched_at: now,
            error: None,
        })
    }

    fn set_snap(&self, seat_id: &str, snap: LiveQuotaSnapshot) {
        if let Ok(mut st) = self.state.lock() {
            st.cache.insert(seat_id.to_string(), snap);
        }
    }

    fn clear_backoff(&self, seat_id: &str) {
        if let Ok(mut st) = self.state.lock() {
            st.consecutive_429.insert(seat_id.to_string(), 0);
            st.cooldown_until.remove(seat_id);
        }
    }

    fn apply_backoff(&self, seat_id: &str, now: DateTime<FixedOffset>, msg: &str) {
        if let Ok(mut st) = self.state.lock() {
            let c = st.consecutive_429.get(seat_id).copied().unwrap_or(0) + 1;
            st.consecutive_429.insert(seat_id.to_string(), c);
            let wait_min = (10 * (1 << (c - 1).min(3))).min(60);
            st.cooldown_until
                .insert(seat_id.to_string(), now + ChronoDuration::minutes(i64::from(wait_min)));
            st.cache.insert(
                seat_id.to_string(),
                error_snap(seat_id, now, &format!("{msg}（{wait_min}m）")),
            );
        }
    }
}

fn try_read_local_codex_auth() -> Option<(String, Option<String>)> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(codex_home) = std::env::var("CODEX_HOME") {
        let trimmed = codex_home.trim();
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(trimmed).join("auth.json"));
        }
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".codex").join("auth.json"));
    }
    for p in candidates {
        let Ok(raw) = fs::read_to_string(&p) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let tokens = val.get("tokens").unwrap_or(&val);
        let Some(access_token) = get_str(tokens, "access_token") else {
            continue;
        };
        let account_id = get_str(tokens, "account_id")
            .or_else(|| get_str(&val, "account_id"))
            .or_else(|| decode_jwt_chatgpt_account_id(&access_token));
        return Some((access_token, account_id));
    }
    None
}

fn decode_jwt_chatgpt_account_id(jwt: &str) -> Option<String> {
    let payload_b64 = jwt.split('.').nth(1)?;
    let bytes = decode_b64url_nopad(payload_b64)?;
    let val: Value = serde_json::from_slice(&bytes).ok()?;
    val.get("https://api.openai.com/auth")
        .and_then(|a| get_str(a, "chatgpt_account_id"))
        .or_else(|| get_str(&val, "chatgpt_account_id"))
}

fn decode_b64url_nopad(input: &str) -> Option<Vec<u8>> {
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    for b in input.bytes() {
        if b == b'=' {
            break;
        }
        let v: u32 = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn try_read_local_copilot_token() -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(local_app) = dirs::data_local_dir() {
        candidates.push(local_app.join("github-copilot").join("hosts.json"));
        candidates.push(local_app.join("github-copilot").join("apps.json"));
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".config").join("github-copilot").join("hosts.json"));
        candidates.push(home.join(".config").join("github-copilot").join("apps.json"));
    }
    for p in candidates {
        let Ok(raw) = fs::read_to_string(&p) else {
            continue;
        };
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        for (_, v) in map {
            if let Some(tok) = get_str(&v, "oauth_token") {
                return Some(tok);
            }
        }
    }
    None
}

fn try_read_local_cursor_access_token() -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(app_data) = dirs::config_dir() {
        candidates.push(
            app_data
                .join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(
            home.join("Library")
                .join("Application Support")
                .join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
    }
    for db_path in candidates {
        if !db_path.is_file() {
            continue;
        }
        let Ok(conn) = open_read_only_sqlite(&db_path) else {
            continue;
        };
        let val: Result<String, _> = conn.query_row(
            "SELECT value FROM ItemTable WHERE key = 'cursorAuth/accessToken' LIMIT 1",
            [],
            |row| row.get(0),
        );
        if let Ok(s) = val {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

// ==================== 公共辅助函数 ====================

fn build_seat_proxy_client(local_port: i32, timeout: Duration) -> reqwest::Result<reqwest::Client> {
    let proxy = reqwest::Proxy::all(format!("http://127.0.0.1:{local_port}"))?;
    reqwest::Client::builder()
        .proxy(proxy)
        .connect_timeout(Duration::from_secs(6))
        .timeout(timeout)
        .user_agent(format!("AgentProxyHub/{}", ProjectMetadata::VERSION))
        .build()
}

fn error_snap(seat_id: &str, now: DateTime<FixedOffset>, msg: &str) -> LiveQuotaSnapshot {
    LiveQuotaSnapshot {
        seat_id: seat_id.to_string(),
        source_kind: "oauth_api".to_string(),
        plan_badge: None,
        credits_badge: None,
        windows: Vec::new(),
        fetched_at: now,
        error: Some(msg.to_string()),
    }
}

async fn read_bounded_utf8<R: AsyncRead + Unpin>(mut reader: R, max_bytes: usize) -> String {
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if buf.len() < max_bytes {
                    let take = n.min(max_bytes - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
                // 超出保存上限后继续丢弃式排空管道，避免子进程写满管道死锁
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

async fn kill_process_tree(pid: Option<u32>, child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(p) = pid {
        let mut tk = Command::new("taskkill");
        tk.args(["/F", "/T", "/PID", &p.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        tk.creation_flags(CREATE_NO_WINDOW);
        let _ = tk.status().await;
    }
    #[cfg(not(windows))]
    let _ = pid;
    let _ = child.kill().await;
}

fn get_str(obj: &Value, name: &str) -> Option<String> {
    obj.get(name)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn get_f64(obj: &Value, name: &str) -> Option<f64> {
    let v = obj.get(name)?;
    if let Some(n) = v.as_f64() {
        return Some(n);
    }
    v.as_str().and_then(|s| s.trim().parse::<f64>().ok())
}

fn get_datetime(obj: &Value, name: &str) -> Option<DateTime<FixedOffset>> {
    let v = obj.get(name)?;
    if let Some(s) = v.as_str() {
        return DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|dt| dt.with_timezone(&Local).fixed_offset());
    }
    if let Some(unix) = v.as_i64() {
        if unix > 1_000_000_000_000 {
            return Utc
                .timestamp_millis_opt(unix)
                .single()
                .map(|dt| dt.with_timezone(&Local).fixed_offset());
        }
        if unix > 1_000_000_000 {
            return Utc
                .timestamp_opt(unix, 0)
                .single()
                .map(|dt| dt.with_timezone(&Local).fixed_offset());
        }
    }
    None
}

fn format_countdown(resets_at: DateTime<FixedOffset>, now: DateTime<FixedOffset>) -> String {
    let diff = resets_at - now;
    let secs = diff.num_seconds();
    if secs <= 0 {
        return "新周期已重置".to_string();
    }
    if secs < 3600 {
        let mins = ((secs as f64) / 60.0).ceil().max(1.0) as i64;
        return format!("{mins}m 后重置");
    }
    if secs < 86400 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        return format!("{h}h {m}m 后重置");
    }
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    format!("{d}d {h}h 后重置")
}

fn format_int_thousands(n: i64) -> String {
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

fn fmt_pct(v: f64) -> String {
    let r = round1(v);
    if (r - r.round()).abs() < 1e-9 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r:.1}")
    }
}

fn fmt_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}
