//! GitHub Releases 自动更新检测、Fail-Closed SHA-256 完整性校验与一键覆盖升级服务。

use chrono::{DateTime, FixedOffset, Utc};
use reqwest::header::{ACCEPT, LOCATION, USER_AGENT};
use reqwest::{Client, Proxy};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::logger::{default_hub_home_dir, HubEventLogger};
use crate::models::ProjectMetadata;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseAssetCandidate {
    pub name: String,
    pub download_url: String,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckReport {
    pub ok: bool,
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub published_at: Option<String>,
    pub html_url: String,
    pub release_notes: String,
    pub asset_name: Option<String>,
    pub download_url: Option<String>,
    pub asset_size_bytes: Option<i64>,
    pub sha256_sums_url: Option<String>,
    pub can_one_click_upgrade: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeProgressSnapshot {
    pub state: String,
    pub target_version: Option<String>,
    pub asset_name: Option<String>,
    pub downloaded_bytes: i64,
    pub total_bytes: i64,
    pub percent: i32,
    pub sha256_verified: bool,
    pub installer_path: Option<String>,
    pub message: String,
    pub updated_at: DateTime<FixedOffset>,
}

impl Default for UpgradeProgressSnapshot {
    fn default() -> Self {
        Self {
            state: "idle".to_string(),
            target_version: None,
            asset_name: None,
            downloaded_bytes: 0,
            total_bytes: 0,
            percent: 0,
            sha256_verified: false,
            installer_path: None,
            message: String::new(),
            updated_at: Utc::now().fixed_offset(),
        }
    }
}

struct CachedCheck {
    report: UpdateCheckReport,
    cached_at: DateTime<Utc>,
}

struct ProgressState {
    snapshot: UpgradeProgressSnapshot,
    running: bool,
}

pub struct AppUpdateService {
    cache: Mutex<Option<CachedCheck>>,
    progress: Arc<Mutex<ProgressState>>,
}

impl Default for AppUpdateService {
    fn default() -> Self {
        Self::new()
    }
}

impl AppUpdateService {
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(None),
            progress: Arc::new(Mutex::new(ProgressState {
                snapshot: UpgradeProgressSnapshot::default(),
                running: false,
            })),
        }
    }

    pub fn get_progress(&self) -> UpgradeProgressSnapshot {
        self.progress
            .lock()
            .map(|g| g.snapshot.clone())
            .unwrap_or_default()
    }

    pub async fn check_for_update(
        &self,
        proxy_url: Option<&str>,
        fallback_local_proxy_url: Option<&str>,
        force: bool,
    ) -> UpdateCheckReport {
        if !force {
            if let Ok(guard) = self.cache.lock() {
                if let Some(ref c) = *guard {
                    if (Utc::now() - c.cached_at).num_minutes() < 15 {
                        return c.report.clone();
                    }
                }
            }
        }

        let current = ProjectMetadata::VERSION.to_string();
        let mut attempts: Vec<Option<String>> = vec![proxy_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)];
        if attempts[0].is_none() {
            if let Some(fb) = fallback_local_proxy_url
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                attempts.push(Some(fb.to_string()));
            }
        }

        let mut last_err = None;
        let url = format!(
            "https://api.github.com/repos/{}/releases/latest",
            ProjectMetadata::REPO_SLUG
        );

        for attempt_proxy in attempts {
            match create_http_client(attempt_proxy.as_deref(), Duration::from_secs(8), true) {
                Ok(client) => match client.get(&url).send().await {
                    Ok(resp) if resp.status().is_success() => match resp.text().await {
                        Ok(json) => {
                            let report = parse_release_json(
                                &json,
                                &current,
                                cfg!(windows),
                                cfg!(target_os = "macos"),
                            );
                            if let Ok(mut guard) = self.cache.lock() {
                                *guard = Some(CachedCheck {
                                    report: report.clone(),
                                    cached_at: Utc::now(),
                                });
                            }
                            return report;
                        }
                        Err(e) => last_err = Some(e.to_string()),
                    },
                    Ok(resp) => {
                        last_err = Some(format!("HTTP {}", resp.status().as_u16()));
                    }
                    Err(e) => last_err = Some(e.to_string()),
                },
                Err(e) => last_err = Some(e),
            }
        }

        UpdateCheckReport {
            ok: false,
            current_version: current.clone(),
            latest_version: current,
            has_update: false,
            published_at: None,
            html_url: format!("{}/releases", ProjectMetadata::REPO_URL),
            release_notes: String::new(),
            asset_name: None,
            download_url: None,
            asset_size_bytes: None,
            sha256_sums_url: None,
            can_one_click_upgrade: false,
            error: Some(last_err.unwrap_or_else(|| "无法连接 GitHub Releases".to_string())),
        }
    }

    pub fn start_one_click_upgrade(
        &self,
        report: UpdateCheckReport,
        proxy_url: Option<String>,
        fallback_local_proxy_url: Option<String>,
    ) -> (bool, UpgradeProgressSnapshot) {
        let (Some(dl_url), Some(asset_name)) =
            (report.download_url.clone(), report.asset_name.clone())
        else {
            return (
                false,
                UpgradeProgressSnapshot {
                    state: "error".to_string(),
                    target_version: Some(report.latest_version),
                    message: "当前版本无可用一键升级安装包，请点击「打开发布页」手动下载。"
                        .to_string(),
                    ..UpgradeProgressSnapshot::default()
                },
            );
        };

        if !report.has_update {
            return (
                false,
                UpgradeProgressSnapshot {
                    state: "error".to_string(),
                    target_version: Some(report.latest_version),
                    message: "当前已是最新版本，无需升级。".to_string(),
                    ..UpgradeProgressSnapshot::default()
                },
            );
        }

        if !is_trusted_github_download_url(&dl_url) {
            return (
                false,
                UpgradeProgressSnapshot {
                    state: "error".to_string(),
                    target_version: Some(report.latest_version),
                    message: "安全拦截：下载地址不在受信任的 GitHub 官方域名白名单内。".to_string(),
                    ..UpgradeProgressSnapshot::default()
                },
            );
        }

        let snapshot = {
            let Ok(mut guard) = self.progress.lock() else {
                return (false, UpgradeProgressSnapshot::default());
            };
            if guard.running {
                return (false, guard.snapshot.clone());
            }
            guard.running = true;
            guard.snapshot = UpgradeProgressSnapshot {
                state: "downloading".to_string(),
                target_version: Some(report.latest_version.clone()),
                asset_name: Some(asset_name.clone()),
                downloaded_bytes: 0,
                total_bytes: report.asset_size_bytes.unwrap_or(0),
                percent: 1,
                sha256_verified: false,
                installer_path: None,
                message: format!("正在准备下载 v{} ({})...", report.latest_version, asset_name),
                updated_at: Utc::now().fixed_offset(),
            };
            guard.snapshot.clone()
        };

        let progress_arc = Arc::clone(&self.progress);
        tokio::spawn(async move {
            let res = execute_upgrade_pipeline(
                &progress_arc,
                report,
                proxy_url,
                fallback_local_proxy_url,
            )
            .await;

            if let Err(err) = res {
                HubEventLogger::default_logger().warn("UPDATE", format!("一键升级失败：{err}"));
                update_progress(&progress_arc, |p| {
                    p.state = "error".to_string();
                    p.message = format!("升级失败：{err}");
                });
            }

            if let Ok(mut guard) = progress_arc.lock() {
                guard.running = false;
            }
        });

        (true, snapshot)
    }
}

fn update_progress(
    progress: &Arc<Mutex<ProgressState>>,
    mutate: impl FnOnce(&mut UpgradeProgressSnapshot),
) {
    if let Ok(mut guard) = progress.lock() {
        mutate(&mut guard.snapshot);
        guard.snapshot.updated_at = Utc::now().fixed_offset();
    }
}

async fn execute_upgrade_pipeline(
    progress: &Arc<Mutex<ProgressState>>,
    report: UpdateCheckReport,
    proxy_url: Option<String>,
    fallback_local_proxy_url: Option<String>,
) -> Result<(), String> {
    let updates_dir = default_hub_home_dir().join("updates");
    fs::create_dir_all(&updates_dir).map_err(|e| format!("创建更新目录失败: {e}"))?;

    let asset_name = report.asset_name.as_deref().ok_or("缺少安装包文件名")?;
    let safe_name = Path::new(asset_name)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("非法安装包文件名")?
        .to_string();
    let final_path = updates_dir.join(&safe_name);
    let part_path = PathBuf::from(format!("{}.part", final_path.display()));

    let mut attempts: Vec<Option<String>> = vec![proxy_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)];
    if attempts[0].is_none() {
        if let Some(fb) = fallback_local_proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            attempts.push(Some(fb.to_string()));
        }
    }

    let dl_url = report.download_url.as_deref().ok_or("缺少下载地址")?;
    let mut used_proxy: Option<String> = None;
    let mut last_err: Option<String> = None;
    let mut downloaded = false;

    for attempt_proxy in attempts {
        let res: Result<(), String> = async {
            let client = create_http_client(
                attempt_proxy.as_deref(),
                Duration::from_secs(240),
                false,
            )?;
            let mut resp = get_with_trusted_redirects(&client, dl_url).await?;
            if !resp.status().is_success() {
                return Err(format!("下载返回 HTTP {}", resp.status().as_u16()));
            }

            let total = resp
                .content_length()
                .map(|v| v as i64)
                .or(report.asset_size_bytes)
                .unwrap_or(0);

            update_progress(progress, |p| {
                p.state = "downloading".to_string();
                p.total_bytes = total;
                p.downloaded_bytes = 0;
                p.percent = 2;
                p.message = if attempt_proxy.is_none() {
                    format!("正在下载 {safe_name}...")
                } else {
                    format!("正在经由本地独立通道下载 {safe_name}...")
                };
            });

            let mut file = tokio::fs::File::create(&part_path)
                .await
                .map_err(|e| format!("创建临时下载文件失败: {e}"))?;
            let mut received: i64 = 0;
            let mut hasher = Sha256::new();

            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("读取下载流失败: {e}"))?
            {
                file.write_all(&chunk)
                    .await
                    .map_err(|e| format!("写入下载文件失败: {e}"))?;
                hasher.update(&chunk);
                received += chunk.len() as i64;
                let pct = if total > 0 {
                    ((received * 92) / total).clamp(2, 92) as i32
                } else {
                    50
                };
                update_progress(progress, |p| {
                    p.downloaded_bytes = received;
                    p.total_bytes = if total > 0 { total } else { received };
                    p.percent = pct;
                    p.message = if total > 0 {
                        format!(
                            "正在下载 v{} ({:.2} MB / {:.2} MB)",
                            report.latest_version,
                            received as f64 / 1024.0 / 1024.0,
                            total as f64 / 1024.0 / 1024.0
                        )
                    } else {
                        format!(
                            "正在下载 v{} ({:.2} MB)",
                            report.latest_version,
                            received as f64 / 1024.0 / 1024.0
                        )
                    };
                });
            }
            file.flush()
                .await
                .map_err(|e| format!("刷新下载文件失败: {e}"))?;
            drop(file);

            if total > 0 && received != total {
                return Err(format!(
                    "安装包下载不完整（已接收 {received} / 预期 {total} 字节）"
                ));
            }
            Ok(())
        }
        .await;

        match res {
            Ok(()) => {
                used_proxy = attempt_proxy;
                downloaded = true;
                break;
            }
            Err(e) => {
                last_err = Some(e);
                let _ = fs::remove_file(&part_path);
            }
        }
    }

    if !downloaded {
        return Err(last_err.unwrap_or_else(|| "下载安装包失败，请检查网络连接".to_string()));
    }

    // 严格 Fail-Closed SHA-256 完整性校验
    let Some(sums_url) = report
        .sha256_sums_url
        .as_deref()
        .filter(|u| is_trusted_github_download_url(u))
    else {
        let _ = fs::remove_file(&part_path);
        return Err("该 Release 缺少受信任的 SHA256SUMS.txt 校验清单，已拒绝执行未校验安装包，请前往 GitHub 发布页手动核验下载。".to_string());
    };

    update_progress(progress, |p| {
        p.state = "verifying".to_string();
        p.percent = 95;
        p.message = "正在校验安装包 SHA-256 完整性...".to_string();
    });

    let sums_text = async {
        let client = create_http_client(used_proxy.as_deref(), Duration::from_secs(15), false)?;
        let resp = get_with_trusted_redirects(&client, sums_url).await?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status().as_u16()));
        }
        resp.text().await.map_err(|e| e.to_string())
    }
    .await
    .map_err(|e| {
        let _ = fs::remove_file(&part_path);
        format!("无法拉取 SHA256SUMS.txt 完成完整性校验（{e}），已丢弃临时安装包。")
    })?;

    let Some(expected_hash) = parse_expected_sha256(&sums_text, &safe_name) else {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "SHA256SUMS.txt 中未找到 {safe_name} 的校验条目，已拒绝执行未校验安装包。"
        ));
    };

    let actual_hash = compute_file_sha256(&part_path).map_err(|e| {
        let _ = fs::remove_file(&part_path);
        format!("计算安装包 SHA-256 失败: {e}")
    })?;

    if !actual_hash.eq_ignore_ascii_case(&expected_hash) {
        let _ = fs::remove_file(&part_path);
        let expected_preview: String = expected_hash.chars().take(12).collect();
        let actual_preview: String = actual_hash.chars().take(12).collect();
        return Err(format!(
            "安装包 SHA-256 校验失败（预期 {expected_preview}…，实际 {actual_preview}…），已自动丢弃"
        ));
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path).map_err(|e| format!("保存已校验安装包失败: {e}"))?;

    HubEventLogger::default_logger().info(
        "UPDATE",
        format!(
            "已下载 v{} 安装包至 {}（SHA-256 校验：通过）",
            report.latest_version,
            final_path.display()
        ),
    );

    if cfg!(windows) && safe_name.to_lowercase().ends_with(".exe") {
        update_progress(progress, |p| {
            p.state = "launching".to_string();
            p.percent = 100;
            p.sha256_verified = true;
            p.installer_path = Some(final_path.to_string_lossy().to_string());
            p.message = format!(
                "已校验完成，正在静默覆盖安装 v{} 并在完成后自动重启...",
                report.latest_version
            );
        });
        launch_windows_silent_upgrade(&final_path)?;
    } else if cfg!(target_os = "macos") {
        let _ = std::process::Command::new("open").arg(&final_path).spawn();
        update_progress(progress, |p| {
            p.state = "ready_manual".to_string();
            p.percent = 100;
            p.sha256_verified = true;
            p.installer_path = Some(final_path.to_string_lossy().to_string());
            p.message = format!(
                "已下载并打开 v{} 镜像 ({safe_name})，请拖入「应用程序」文件夹完成覆盖升级。",
                report.latest_version
            );
        });
    } else {
        update_progress(progress, |p| {
            p.state = "ready_manual".to_string();
            p.percent = 100;
            p.sha256_verified = true;
            p.installer_path = Some(final_path.to_string_lossy().to_string());
            p.message = format!("已下载至 {}，请手动执行安装。", final_path.display());
        });
    }

    Ok(())
}

/// 构造 Windows 静默覆盖安装程序启动参数（不套 cmd.exe 壳）
pub fn build_windows_upgrade_args() -> &'static [&'static str] {
    &["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-", "/RELAUNCH=1"]
}

fn launch_windows_silent_upgrade(installer_path: &Path) -> Result<(), String> {
    let mut cmd = std::process::Command::new(installer_path);
    cmd.args(build_windows_upgrade_args());
    if let Some(parent) = installer_path.parent() {
        cmd.current_dir(parent);
    }
    cmd.spawn()
        .map_err(|e| format!("拉起 Windows 安装程序失败: {e}"))?;
    Ok(())
}

/// 纯函数解析 GitHub Release JSON 并挑选最匹配当前操作系统的安装包资产
pub fn parse_release_json(
    json: &str,
    current_version: &str,
    is_windows: bool,
    is_mac: bool,
) -> UpdateCheckReport {
    let parsed: serde_json::Value = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(e) => {
            return UpdateCheckReport {
                ok: false,
                current_version: current_version.to_string(),
                latest_version: current_version.to_string(),
                has_update: false,
                published_at: None,
                html_url: format!("{}/releases", ProjectMetadata::REPO_URL),
                release_notes: String::new(),
                asset_name: None,
                download_url: None,
                asset_size_bytes: None,
                sha256_sums_url: None,
                can_one_click_upgrade: false,
                error: Some(format!("解析 Release JSON 失败: {e}")),
            };
        }
    };

    let tag = parsed
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or(current_version);
    let clean_latest = tag.trim_start_matches(['v', 'V']).to_string();
    let html_url = parsed
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}/releases", ProjectMetadata::REPO_URL));
    let published_at = parsed
        .get("published_at")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let body = parsed
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let has_update = is_newer_version(&clean_latest, current_version);

    let mut assets = Vec::new();
    let mut sha_sums_url: Option<String> = None;
    if let Some(arr) = parsed.get("assets").and_then(|v| v.as_array()) {
        for a in arr {
            let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            let dl = a
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let size = a.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
            if name.is_empty() || dl.is_empty() {
                continue;
            }
            let lower = name.to_lowercase();
            if lower.contains("sha256") && lower.ends_with(".txt") {
                sha_sums_url = Some(dl.to_string());
            } else {
                assets.push(ReleaseAssetCandidate {
                    name: name.to_string(),
                    download_url: dl.to_string(),
                    size_bytes: size,
                });
            }
        }
    }

    let selected = select_best_asset_for_platform(&assets, is_windows, is_mac);
    let can_one_click = has_update
        && selected
            .as_ref()
            .is_some_and(|s| is_trusted_github_download_url(&s.download_url))
        && sha_sums_url
            .as_deref()
            .is_some_and(is_trusted_github_download_url);

    UpdateCheckReport {
        ok: true,
        current_version: current_version.to_string(),
        latest_version: clean_latest,
        has_update,
        published_at,
        html_url,
        release_notes: body,
        asset_name: selected.as_ref().map(|s| s.name.clone()),
        download_url: selected.as_ref().map(|s| s.download_url.clone()),
        asset_size_bytes: selected.as_ref().map(|s| s.size_bytes),
        sha256_sums_url: sha_sums_url,
        can_one_click_upgrade: can_one_click,
        error: None,
    }
}

/// 比较语义版本号（支持 0.8.9 / 2.0.0 / 2.0.0-alpha.1）
pub fn is_newer_version(latest: &str, current: &str) -> bool {
    let Some((l_nums, l_pre)) = parse_semver_tuple(latest) else {
        return false;
    };
    let Some((c_nums, c_pre)) = parse_semver_tuple(current) else {
        return false;
    };
    if l_nums != c_nums {
        return l_nums > c_nums;
    }
    // 正式版 > 预发布版
    match (l_pre, c_pre) {
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (Some(lp), Some(cp)) => lp > cp,
        (None, None) => false,
    }
}

fn parse_semver_tuple(raw: &str) -> Option<(Vec<u64>, Option<String>)> {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    if clean.is_empty() {
        return None;
    }
    let (core, pre) = match clean.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (clean, None),
    };
    let mut nums = Vec::new();
    for part in core.split('.') {
        nums.push(part.parse::<u64>().ok()?);
    }
    while nums.len() < 3 {
        nums.push(0);
    }
    Some((nums, pre))
}

pub fn select_best_asset_for_platform(
    assets: &[ReleaseAssetCandidate],
    is_windows: bool,
    is_mac: bool,
) -> Option<ReleaseAssetCandidate> {
    if is_windows {
        return assets
            .iter()
            .find(|a| {
                let l = a.name.to_lowercase();
                l.ends_with("-win-x64.exe") && !l.contains("standalone")
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_lowercase().ends_with(".exe"))
            })
            .cloned();
    }
    if is_mac {
        return assets
            .iter()
            .find(|a| a.name.to_lowercase().ends_with(".dmg"))
            .cloned();
    }
    None
}

pub fn is_trusted_github_download_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.to_lowercase()) else {
        return false;
    };
    if host == "github.com" {
        let prefix = format!("/{}/", ProjectMetadata::REPO_SLUG).to_lowercase();
        return parsed.path().to_lowercase().starts_with(&prefix);
    }
    matches!(
        host.as_str(),
        "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

pub fn parse_expected_sha256(sums_text: &str, asset_name: &str) -> Option<String> {
    if sums_text.trim().is_empty() || asset_name.trim().is_empty() {
        return None;
    }
    for raw_line in sums_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 {
            let file_part = parts[parts.len() - 1].trim_start_matches('*');
            if file_part.eq_ignore_ascii_case(asset_name)
                && parts[0].len() == 64
                && parts[0].bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Some(parts[0].to_lowercase());
            }
        }
    }
    None
}

fn compute_file_sha256(path: &Path) -> std::io::Result<String> {
    let mut f = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut f, &mut hasher)?;
    Ok(hex::encode(hasher.finalize()))
}

async fn get_with_trusted_redirects(
    client: &Client,
    initial_url: &str,
) -> Result<reqwest::Response, String> {
    let mut current_url = initial_url.to_string();
    for _ in 0..5 {
        if !is_trusted_github_download_url(&current_url) {
            return Err(format!(
                "安全拦截：下载重定向目标不在受信任域名白名单内 ({current_url})"
            ));
        }
        let resp = client
            .get(&current_url)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let code = resp.status().as_u16();
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("下载跳转缺少 Location 响应头")?;
            let base = Url::parse(&current_url).map_err(|e| e.to_string())?;
            let resolved = base.join(loc).map_err(|e| e.to_string())?;
            current_url = resolved.to_string();
            continue;
        }
        return Ok(resp);
    }
    Err("下载重定向次数过多，已中止".to_string())
}

fn create_http_client(
    proxy_url: Option<&str>,
    timeout: Duration,
    allow_redirects: bool,
) -> Result<Client, String> {
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .timeout(timeout)
        .default_headers({
            let mut map = reqwest::header::HeaderMap::new();
            map.insert(
                USER_AGENT,
                format!("AgentProxyHub/{}", ProjectMetadata::VERSION)
                    .parse()
                    .unwrap(),
            );
            map.insert(ACCEPT, "application/vnd.github+json".parse().unwrap());
            map
        });

    if !allow_redirects {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }

    if let Some(p) = proxy_url.map(str::trim).filter(|s| !s.is_empty()) {
        let proxy = Proxy::all(p).map_err(|e| format!("代理配置无效: {e}"))?;
        builder = builder.proxy(proxy);
    } else {
        builder = builder.no_proxy();
    }

    builder.build().map_err(|e| e.to_string())
}
