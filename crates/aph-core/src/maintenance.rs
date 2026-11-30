//! 本地配置目录体积统计与冗余接管备份/临时文件安全清理服务。
//! 严禁删改 state.json、.vault.key、profiles/ 用户数据、符号链接与当前在用接管备份。

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::logger::default_hub_home_dir;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageStatsDto {
    pub hub_dir: String,
    pub total_bytes: i64,
    pub file_count: i32,
    pub takeover_backup_count: i32,
    pub temp_file_count: i32,
    pub launcher_file_count: i32,
    pub profile_count: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanupResult {
    pub removed_files: i32,
    pub freed_bytes: i64,
    pub message: String,
    pub stats: StorageStatsDto,
}

pub struct StorageMaintenanceService {
    hub_dir: PathBuf,
}

impl StorageMaintenanceService {
    /// 当传入 `custom_user_home` 时使用 `<custom_user_home>/.agent-proxy-hub`（与 C# 构造语义一致）；
    /// 否则遵循 `AGENT_PROXY_HUB_HOME` 或 `~/.agent-proxy-hub`。
    pub fn new(custom_user_home: Option<&Path>) -> Self {
        let hub_dir = match custom_user_home {
            Some(home) if !home.as_os_str().is_empty() => home.join(".agent-proxy-hub"),
            _ => default_hub_home_dir(),
        };
        Self { hub_dir }
    }

    /// 直接指定数据目录（用于隔离测试）
    pub fn from_hub_dir(hub_dir: PathBuf) -> Self {
        Self { hub_dir }
    }

    pub fn hub_dir(&self) -> &Path {
        &self.hub_dir
    }

    pub fn get_storage_stats(&self) -> StorageStatsDto {
        let mut dto = StorageStatsDto {
            hub_dir: self.hub_dir.to_string_lossy().to_string(),
            ..StorageStatsDto::default()
        };
        if !self.hub_dir.exists() {
            return dto;
        }

        let mut stack = vec![self.hub_dir.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if is_symlink_or_reparse(&meta) {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                } else if meta.is_file() {
                    dto.total_bytes += meta.len() as i64;
                    dto.file_count += 1;

                    let full_lower = path.to_string_lossy().to_lowercase();
                    let name_lower = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_lowercase();

                    if full_lower.contains("takeover-backups") {
                        dto.takeover_backup_count += 1;
                    }
                    if full_lower.contains("launchers") {
                        dto.launcher_file_count += 1;
                    }
                    if name_lower.ends_with(".tmp") || name_lower.ends_with(".import-tmp") {
                        dto.temp_file_count += 1;
                    }
                }
            }
        }

        let profiles_dir = self.hub_dir.join("profiles");
        if let Ok(app_dirs) = fs::read_dir(&profiles_dir) {
            for app_dir in app_dirs.flatten() {
                if app_dir.path().is_dir() {
                    if let Ok(sub) = fs::read_dir(app_dir.path()) {
                        dto.profile_count += sub.flatten().filter(|e| e.path().is_dir()).count() as i32;
                    }
                }
            }
        }

        dto
    }

    /// 仅安全清理未在接管中的冗余备份与中断临时文件，绝不动 state.json / .vault.key / profiles / 符号链接
    pub fn cleanup_redundant_files(
        &self,
        active_taken_over_seat_ids: &[String],
    ) -> StorageCleanupResult {
        if !self.hub_dir.exists() {
            return StorageCleanupResult {
                removed_files: 0,
                freed_bytes: 0,
                message: "配置目录尚未生成冗余文件".to_string(),
                stats: self.get_storage_stats(),
            };
        }

        let mut removed = 0i32;
        let mut freed = 0i64;

        let profiles_root = self.hub_dir.join("profiles");
        for tmp_path in enumerate_managed_files_safe(&self.hub_dir, &profiles_root) {
            let name_lower = tmp_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            if name_lower.ends_with(".tmp") || name_lower.ends_with(".import-tmp") {
                try_delete(&tmp_path, &mut removed, &mut freed);
            }
        }

        let backup_dir = self.hub_dir.join("takeover-backups");
        if backup_dir.exists() {
            let active_set: HashSet<String> = active_taken_over_seat_ids
                .iter()
                .map(|s| s.to_lowercase())
                .collect();

            if let Ok(entries) = fs::read_dir(&backup_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Ok(meta) = fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if is_symlink_or_reparse(&meta) || !meta.is_file() {
                        continue;
                    }
                    let file_name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("");
                    let lower = file_name.to_lowercase();
                    if !lower.ends_with(".bak") && !lower.ends_with(".backup.json") {
                        continue;
                    }

                    let seat_key = resolve_seat_key_from_backup_filename(file_name);
                    if !active_set.contains(&seat_key.to_lowercase()) {
                        try_delete(&path, &mut removed, &mut freed);
                    }
                }
            }
        }

        let after = self.get_storage_stats();
        let message = if removed > 0 {
            format!(
                "已安全清理 {removed} 个临时/失效备份文件，释放 {:.1} KB（已保留全部 state.json 与在用接管备份）",
                freed as f64 / 1024.0
            )
        } else {
            "当前环境非常整洁，无可清理的失效备份或临时文件。".to_string()
        };

        StorageCleanupResult {
            removed_files: removed,
            freed_bytes: freed,
            message,
            stats: after,
        }
    }
}

pub fn resolve_seat_key_from_backup_filename(file_name: &str) -> String {
    let mut seat_key = file_name.to_string();
    let lower = file_name.to_lowercase();
    for suffix in [".backup.json", ".json.bak", ".ps1.bak", ".bak"] {
        if lower.ends_with(suffix) {
            let new_len = seat_key.len() - suffix.len();
            seat_key.truncate(new_len);
            break;
        }
    }
    if seat_key.eq_ignore_ascii_case("agy-ide") || seat_key.eq_ignore_ascii_case("agy-run-launch") {
        return "agy".to_string();
    }
    seat_key
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn enumerate_managed_files_safe(root_dir: &Path, profiles_root: &Path) -> Vec<PathBuf> {
    let mut results = Vec::new();
    let mut stack = vec![root_dir.to_path_buf()];

    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_symlink_or_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                if is_same_or_inside_path(&path, profiles_root) {
                    continue;
                }
                stack.push(path);
            } else if meta.is_file() {
                results.push(path);
            }
        }
    }

    results
}

fn is_same_or_inside_path(candidate: &Path, target_root: &Path) -> bool {
    #[cfg(windows)]
    {
        let c = candidate.to_string_lossy().to_lowercase();
        let r = target_root.to_string_lossy().to_lowercase();
        c == r || c.starts_with(&format!("{r}\\")) || c.starts_with(&format!("{r}/"))
    }
    #[cfg(not(windows))]
    {
        candidate == target_root || candidate.starts_with(target_root)
    }
}

fn try_delete(path: &Path, removed: &mut i32, freed: &mut i64) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if is_symlink_or_reparse(&meta) {
            return;
        }
        let len = meta.len() as i64;
        if fs::remove_file(path).is_ok() {
            *removed += 1;
            *freed += len;
        }
    }
}
