//! 线程安全内存环形日志（上限 500 条）与按日滚动脱敏落盘日志（保留 5 天）。

use chrono::{DateTime, FixedOffset, Local, NaiveDateTime, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, RwLock};

const MAX_MEMORY_ENTRIES: usize = 500;
const MAX_DAILY_LOG_FILES: usize = 5;
const PRELOAD_MAX_ENTRIES: usize = 200;

/// 脱敏运行时事件记录
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubLogEntry {
    pub timestamp: DateTime<FixedOffset>,
    pub level: String,
    pub category: String,
    pub message: String,
}

static LOG_LINE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(\d{4}-\d{2}-\d{2}\s+\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:\s+[+-]\d{2}:?\d{2})?)\s+\[([A-Za-z]+)\]\s+\[([A-Za-z0-9_-]+)\]\s+(.*)$")
        .unwrap()
});
static ENC_BLOB_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"enc:v1:[A-Za-z0-9+/=_-]+").unwrap());
static BEARER_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)Bearer\s+[A-Za-z0-9._~+/=-]+").unwrap());
static BASIC_AUTH_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)Basic\s+[A-Za-z0-9+/=]+").unwrap());
static URL_CREDS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"://[^/\s:@]+:[^@\s]+@").unwrap());
static SINGLE_SECRET_URI_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(trojan|vless|ss|hy2|hysteria2|tuic)://[^/\s:@]+@").unwrap()
});
static QUERY_SECRET_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)([?&])(token|key|password|auth|secret)=([^&\s]+)").unwrap()
});
static PROVIDER_TOKEN_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?:sk-[A-Za-z0-9._-]{12,}|AIza[0-9A-Za-z_-]{20,}|ya29\.[0-9A-Za-z._-]{16,}|1//[0-9A-Za-z._-]{16,}|GOCSPX-[0-9A-Za-z_-]{16,}|gh[ousp]_[0-9A-Za-z_]{16,})").unwrap()
});
static JSON_SECRET_FIELD_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)("(?:access_token|refresh_token|id_token|api_key|apiKey|client_secret|clientSecret|password|totp_secret|secret)"\s*:\s*")([^"]+)(")"#).unwrap()
});

static DEFAULT_LOGGER: Lazy<HubEventLogger> = Lazy::new(|| HubEventLogger::new(None));

/// 线程安全事件日志中心
pub struct HubEventLogger {
    entries: Mutex<VecDeque<HubLogEntry>>,
    disk_lock: Mutex<()>,
    log_dir: RwLock<PathBuf>,
    last_prune_unix: AtomicI64,
}

impl HubEventLogger {
    pub fn default_logger() -> &'static Self {
        &DEFAULT_LOGGER
    }

    /// 供隔离测试或自定义数据目录重定向默认日志落盘目录，防止测试污染用户真实主目录 `~/.agent-proxy-hub/logs`
    pub fn redirect_log_dir(&self, dir: PathBuf) {
        if let Ok(mut g) = self.log_dir.write() {
            *g = dir;
        }
    }

    pub fn new(custom_directory: Option<&Path>) -> Self {
        let log_dir = match custom_directory {
            Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
            _ => default_hub_home_dir().join("logs"),
        };

        let logger = Self {
            entries: Mutex::new(VecDeque::with_capacity(MAX_MEMORY_ENTRIES)),
            disk_lock: Mutex::new(()),
            log_dir: RwLock::new(log_dir.clone()),
            last_prune_unix: AtomicI64::new(0),
        };

        if fs::create_dir_all(&log_dir).is_ok() {
            logger.preload_recent_from_disk();
        }
        logger
    }

    /// 严格脱敏凭据、密文块、Authorization 头、单段/双段 URI 密钥与 CRLF 注入
    pub fn redact_secrets(text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let s = text.replace(['\r', '\n'], " ");
        let s = ENC_BLOB_RE.replace_all(&s, "enc:v1:[REDACTED]");
        let s = BEARER_RE.replace_all(&s, "Bearer [REDACTED]");
        let s = BASIC_AUTH_RE.replace_all(&s, "Basic [REDACTED]");
        let s = URL_CREDS_RE.replace_all(&s, "://***:***@");
        let s = SINGLE_SECRET_URI_RE.replace_all(&s, "$1://[REDACTED]@");
        let s = QUERY_SECRET_RE.replace_all(&s, "$1$2=[REDACTED]");
        let s = JSON_SECRET_FIELD_RE.replace_all(&s, "$1[REDACTED]$3");
        let s = PROVIDER_TOKEN_RE.replace_all(&s, "[REDACTED_TOKEN]");
        s.into_owned()
    }

    pub fn info(&self, category: &str, message: impl AsRef<str>) {
        self.write("INFO", category, message.as_ref());
    }

    pub fn warn(&self, category: &str, message: impl AsRef<str>) {
        self.write("WARN", category, message.as_ref());
    }

    pub fn error(&self, category: &str, message: impl AsRef<str>) {
        self.write("ERROR", category, message.as_ref());
    }

    pub fn write(&self, level: &str, category: &str, message: &str) {
        let norm_level = {
            let trimmed = level.trim().replace(['\r', '\n'], "");
            if trimmed.is_empty() {
                "INFO".to_string()
            } else {
                trimmed.to_uppercase()
            }
        };
        let norm_cat = {
            let trimmed = category.trim().replace(['\r', '\n'], "");
            if trimmed.is_empty() {
                "SYSTEM".to_string()
            } else {
                trimmed.to_uppercase()
            }
        };
        let safe_msg = Self::redact_secrets(message);

        let entry = HubLogEntry {
            timestamp: Local::now().fixed_offset(),
            level: norm_level,
            category: norm_cat,
            message: safe_msg,
        };

        if let Ok(mut guard) = self.entries.lock() {
            guard.push_back(entry.clone());
            while guard.len() > MAX_MEMORY_ENTRIES {
                guard.pop_front();
            }
        }

        // 将磁盘 I/O 移出内存锁，避免阻塞热路径
        if let Ok(_disk) = self.disk_lock.lock() {
            self.append_to_daily_file(&entry);
        }
    }

    pub fn query(
        &self,
        level: Option<&str>,
        keyword: Option<&str>,
        limit: usize,
    ) -> Vec<HubLogEntry> {
        let cap = limit.clamp(1, MAX_MEMORY_ENTRIES);
        let lv = level
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("ALL"))
            .map(|s| s.to_uppercase());
        let kw = keyword
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase());

        let Ok(guard) = self.entries.lock() else {
            return Vec::new();
        };

        guard
            .iter()
            .rev()
            .filter(|e| {
                if let Some(ref target_lv) = lv {
                    if !e.level.eq_ignore_ascii_case(target_lv) {
                        return false;
                    }
                }
                if let Some(ref target_kw) = kw {
                    if !e.message.to_lowercase().contains(target_kw)
                        && !e.category.to_lowercase().contains(target_kw)
                    {
                        return false;
                    }
                }
                true
            })
            .take(cap)
            .cloned()
            .collect()
    }

    pub fn clear_memory(&self) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.clear();
        }
    }

    fn preload_recent_from_disk(&self) {
        let dir = self
            .log_dir
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| default_hub_home_dir().join("logs"));
        let Ok(read_dir) = fs::read_dir(&dir) else {
            return;
        };
        let mut files: Vec<PathBuf> = read_dir
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("hub-") && n.ends_with(".log"))
            })
            .collect();

        files.sort_by(|a, b| {
            b.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
                .cmp(&a.file_name().unwrap_or_default().to_string_lossy().to_lowercase())
        });
        let mut recent: Vec<PathBuf> = files.into_iter().take(2).collect();
        recent.reverse();

        let mut parsed = Vec::new();
        for file in recent {
            let Ok(f) = fs::File::open(&file) else {
                continue;
            };
            let reader = BufReader::new(f);
            let mut ring: VecDeque<String> = VecDeque::with_capacity(PRELOAD_MAX_ENTRIES + 1);
            for line in reader.lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    ring.push_back(line);
                    if ring.len() > PRELOAD_MAX_ENTRIES {
                        ring.pop_front();
                    }
                }
            }
            for tail_line in ring {
                if let Some(entry) = Self::try_parse_log_line(&tail_line) {
                    parsed.push(entry);
                }
            }
        }

        if parsed.is_empty() {
            return;
        }
        let start = parsed.len().saturating_sub(PRELOAD_MAX_ENTRIES);
        if let Ok(mut guard) = self.entries.lock() {
            for item in parsed.into_iter().skip(start) {
                guard.push_back(item);
                while guard.len() > MAX_MEMORY_ENTRIES {
                    guard.pop_front();
                }
            }
        }
    }

    fn try_parse_log_line(line: &str) -> Option<HubLogEntry> {
        let caps = LOG_LINE_RE.captures(line)?;
        let ts_raw = caps.get(1)?.as_str();
        let ts = parse_log_timestamp(ts_raw).unwrap_or_else(|| Local::now().fixed_offset());
        let level = caps.get(2)?.as_str().trim().to_uppercase();
        let category = caps.get(3)?.as_str().trim().to_uppercase();
        let message = Self::redact_secrets(caps.get(4)?.as_str());

        Some(HubLogEntry {
            timestamp: ts,
            level: if level.is_empty() {
                "INFO".to_string()
            } else {
                level
            },
            category: if category.is_empty() {
                "SYSTEM".to_string()
            } else {
                category
            },
            message,
        })
    }

    fn append_to_daily_file(&self, entry: &HubLogEntry) {
        let dir = self
            .log_dir
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| default_hub_home_dir().join("logs"));
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let local_ts = entry.timestamp.with_timezone(&Local);
        let file_name = format!("hub-{}.log", local_ts.format("%Y%m%d"));
        let file_path = dir.join(file_name);

        let line = format!(
            "{} [{}] [{}] {}\n",
            entry.timestamp.format("%Y-%m-%d %H:%M:%S%.3f %:z"),
            entry.level,
            entry.category,
            entry.message
        );
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&file_path) {
            let _ = f.write_all(line.as_bytes());
        }

        // 每小时最多清理一次超过保留天数的历史日志文件
        let now_unix = Utc::now().timestamp();
        let prev = self.last_prune_unix.load(Ordering::Relaxed);
        if now_unix - prev > 3600 {
            self.last_prune_unix.store(now_unix, Ordering::Relaxed);
            if let Ok(read_dir) = fs::read_dir(&dir) {
                let mut files: Vec<PathBuf> = read_dir
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with("hub-") && n.ends_with(".log"))
                    })
                    .collect();
                files.sort_by(|a, b| {
                    b.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase()
                        .cmp(&a.file_name().unwrap_or_default().to_string_lossy().to_lowercase())
                });
                for old in files.into_iter().skip(MAX_DAILY_LOG_FILES) {
                    let _ = fs::remove_file(old);
                }
            }
        }
    }
}

fn parse_log_timestamp(raw: &str) -> Option<DateTime<FixedOffset>> {
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f %:z",
        "%Y-%m-%d %H:%M:%S%.f %z",
        "%Y-%m-%d %H:%M:%S %:z",
        "%Y-%m-%d %H:%M:%S %z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(raw, fmt) {
            return Some(dt);
        }
    }
    for fmt in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(raw, fmt) {
            if let Some(local_dt) = ndt.and_local_timezone(Local).single() {
                return Some(local_dt.fixed_offset());
            }
        }
    }
    None
}

/// 统一获取 Agent Proxy Hub 主数据目录（优先遵循 AGENT_PROXY_HUB_HOME 环境变量）
pub fn default_hub_home_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("AGENT_PROXY_HUB_HOME") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".agent-proxy-hub")
}
