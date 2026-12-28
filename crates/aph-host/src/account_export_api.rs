//! 多平台账号信息安全导出、受控落盘与加密备份包 / 跨平台无损包统一回导 API。
//!
//! 安全基线：
//! - 仅开放 `POST /api/accounts/export` 与 `POST /api/accounts/export/reveal`
//! - 强制校验 `Sec-Fetch-Site`（仅允许 `same-origin` 或 `none`），响应头强制 `Cache-Control: no-store`
//! - `is_verify_only` 验证预览模式禁止导出任何含密凭据
//! - 服务端不接受任意落盘路径，仅写入受控下载目录并按白名单文件名落盘（Unix 下强制 0600 权限）
//! - 审计日志严禁写入任何口令、密码、Token 或 API Key 明文

use crate::accounts_api::{
    best_effort_fetch_agy_quota, refresh_token_auto_match, refresh_token_auto_match_with_cache,
    resolve_gemini_cli_oauth_candidates, resolve_oauth_candidates, resolve_route_for_seat,
    upsert_account_locked,
};
use crate::coordinator::HubCoordinator;
use crate::multi_accounts_api::best_effort_fetch_platform_quota;
use crate::requests::{AccountExportRequest, AccountImportRtRequest, RevealExportFileRequest};
use aph_apps::{
    build_safe_export_filename, decode_jwt_aud_unverified, decode_jwt_email_unverified,
    decrypt_accounts_aphbak,
    export_accounts_bundle, extract_codex_jwt_claims, fetch_google_userinfo,
    is_encrypted_accounts_aphbak, is_generic_cli_api_key_platform, is_safe_export_filename,
    normalize_codebuddy_region, normalize_platform_id, parse_aph_accounts_bundle,
    parse_external_accounts_bundle, platform_display_name, platform_primary_seat_id,
    refresh_claude_access_token, refresh_codebuddy_access_token, refresh_codex_access_token,
    refresh_kiro_access_token, validate_custom_api_base_url, AccountExportFormat,
    AccountExportOptions, AccountExportSecretLevel, CrossPlatformBundleItem, PLATFORM_ANTIGRAVITY,
    PLATFORM_CLAUDE, PLATFORM_CODEBUDDY, PLATFORM_CODEX, PLATFORM_GEMINI_CLI, PLATFORM_KIRO,
};
use aph_core::{new_short_hex, HubEventLogger, ManagedAccount};
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{Local, Utc};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type ApiResult = (StatusCode, Json<Value>);

fn ok_json<T: serde::Serialize>(v: T) -> ApiResult {
    (
        StatusCode::OK,
        Json(serde_json::to_value(v).unwrap_or_else(|_| json!({}))),
    )
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> ApiResult {
    (status, Json(json!({ "message": msg.into() })))
}

fn check_same_origin_header(headers: &HeaderMap) -> Result<(), Response> {
    if let Some(sfs) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        let norm = sfs.trim();
        if !norm.eq_ignore_ascii_case("same-origin") && !norm.eq_ignore_ascii_case("none") {
            return Err((
                StatusCode::FORBIDDEN,
                Json(json!({ "message": "Forbidden: non-same-origin account export access denied" })),
            )
                .into_response());
        }
    }
    Ok(())
}

fn attach_no_store_headers(mut resp: Response) -> Response {
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate, max-age=0"),
    );
    resp.headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    resp
}

/// 解析服务端受控导出目录：
/// - 隔离测试环境（设置 `custom_user_home`）写入 `<custom_user_home>/Downloads`
/// - 正常本机环境优先写入系统下载目录 `Downloads`，不可用时回退 `~/.agent-proxy-hub/exports`
pub fn resolve_account_export_dir(coord: &HubCoordinator) -> Result<PathBuf, String> {
    let dir = if let Some(ref custom_home) = coord.custom_user_home {
        custom_home.join("Downloads")
    } else if let Some(dl) = dirs::download_dir() {
        dl
    } else if let Some(home) = dirs::home_dir() {
        home.join(".agent-proxy-hub").join("exports")
    } else {
        return Err("无法解析本机下载或导出目录。".to_string());
    };
    fs::create_dir_all(&dir).map_err(|e| format!("创建导出目录失败: {e}"))?;
    Ok(dir)
}

/// 原子防冲突落盘（Unix 下强制 0600 仅本人可读）
fn write_export_file_safely(
    dir: &Path,
    suggested_name: &str,
    content: &str,
) -> Result<(String, PathBuf), String> {
    let (stem, ext) = match suggested_name.rsplit_once('.') {
        Some((s, e)) => (s, e),
        None => (suggested_name, "txt"),
    };
    let mut final_name = suggested_name.to_string();
    let mut target = dir.join(&final_name);
    let mut seq = 2usize;
    while target.exists() {
        final_name = format!("{stem}-{seq}.{ext}");
        target = dir.join(&final_name);
        seq += 1;
        if seq > 999 {
            return Err("导出目录中同名文件过多，请稍后重试。".to_string());
        }
    }

    let tmp_path = dir.join(format!(".{final_name}.tmp-{}", new_short_hex(6)));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|e| format!("创建临时导出文件失败: {e}"))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("写入导出文件失败: {e}"))?;
        let _ = f.sync_all();
    }
    #[cfg(not(unix))]
    {
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)
            .map_err(|e| format!("创建临时导出文件失败: {e}"))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("写入导出文件失败: {e}"))?;
        let _ = f.sync_all();
    }

    fs::rename(&tmp_path, &target).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("原子保存导出文件失败: {e}")
    })?;

    Ok((final_name, target))
}

fn reveal_file_in_os_shell(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let path_str = path.to_string_lossy();
        if path_str.contains('"') || path_str.contains('\r') || path_str.contains('\n') || path_str.contains('\0') {
            return Err("导出文件路径包含非法字符，已拒绝打开。".to_string());
        }
        // Windows explorer.exe 要求 /select,"<path>" 无前导引号包裹 /select,，否则用户名含空格时会退回文档目录
        let raw_select_arg = format!("/select,\"{path_str}\"");
        std::process::Command::new("explorer.exe")
            .raw_arg(raw_select_arg)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("打开资源管理器失败: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map_err(|e| format!("打开 Finder 失败: {e}"))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target_dir = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open")
            .arg(target_dir)
            .spawn()
            .map_err(|e| format!("打开文件管理器失败: {e}"))?;
    }
    Ok(())
}

// ==================== 1. 安全导出账号接口 POST /api/accounts/export ====================

pub async fn api_export_accounts(
    State(coord): State<Arc<HubCoordinator>>,
    headers: HeaderMap,
    Json(req): Json<AccountExportRequest>,
) -> Response {
    if let Err(resp) = check_same_origin_header(&headers) {
        return resp;
    }

    let format = if req.format.trim().is_empty() {
        AccountExportFormat::Json
    } else {
        match AccountExportFormat::parse(&req.format) {
            Some(f) => f,
            None => {
                return attach_no_store_headers(
                    err_json(
                        StatusCode::BAD_REQUEST,
                        format!("不支持的导出格式: {}（支持 json / txt / txt_tokens / csv / aphbak）", req.format),
                    )
                    .into_response(),
                );
            }
        }
    };

    let secret_level = if req.secret_level.trim().is_empty() {
        AccountExportSecretLevel::Full
    } else {
        match AccountExportSecretLevel::parse(&req.secret_level) {
            Some(s) => s,
            None => {
                return attach_no_store_headers(
                    err_json(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "不支持的凭据导出级别: {}（支持 full / tokens_only / redacted）",
                            req.secret_level
                        ),
                    )
                    .into_response(),
                );
            }
        }
    };

    if coord.is_verify_only && secret_level != AccountExportSecretLevel::Redacted {
        return attach_no_store_headers(
            err_json(
                StatusCode::FORBIDDEN,
                "当前处于只读验证预览模式，禁止导出含密凭据（仅允许安全脱敏台账导出）。",
            )
            .into_response(),
        );
    }

    let scope = if req.scope.trim().is_empty() {
        if !req.account_ids.is_empty() {
            "selected".to_string()
        } else if req.platform.as_deref().is_some_and(|p| !p.trim().is_empty()) {
            "platform".to_string()
        } else {
            "all".to_string()
        }
    } else {
        req.scope.trim().to_ascii_lowercase()
    };

    let (selected_accounts, nodes, active_ids, scope_slug, scope_label) = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        let pools = coord.build_all_platform_pools(&d);
        let mut active: HashSet<String> = HashSet::new();
        for p in &pools {
            if let Some(ref aid) = p.active_account_id {
                active.insert(aid.clone());
            }
        }
        let agy_summary = coord.build_account_pool_summary(&d);
        if let Some(ref aid) = agy_summary.active_account_id {
            active.insert(aid.clone());
        }

        let (mut filtered, slug, label): (Vec<ManagedAccount>, String, String) =
            match scope.as_str() {
                "selected" => {
                    if req.account_ids.is_empty() {
                        return attach_no_store_headers(
                            err_json(StatusCode::BAD_REQUEST, "请先勾选至少一个需要导出的账号。")
                                .into_response(),
                        );
                    }
                    let id_set: HashSet<&str> =
                        req.account_ids.iter().map(|s| s.trim()).collect();
                    let list: Vec<ManagedAccount> = d
                        .accounts
                        .iter()
                        .filter(|a| id_set.contains(a.id.as_str()))
                        .cloned()
                        .collect();
                    let slug = if list.len() == 1 {
                        normalize_platform_id(&list[0].platform)
                            .unwrap_or("single")
                            .to_string()
                    } else {
                        "selected".to_string()
                    };
                    (list, slug, "已勾选账号".to_string())
                }
                "platform" => {
                    let Some(raw_plat) = req
                        .platform
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return attach_no_store_headers(
                            err_json(StatusCode::BAD_REQUEST, "按平台导出时必须指定目标平台。")
                                .into_response(),
                        );
                    };
                    let Some(norm_plat) = normalize_platform_id(raw_plat) else {
                        return attach_no_store_headers(
                            err_json(
                                StatusCode::BAD_REQUEST,
                                format!("暂不支持该账号管理平台: {raw_plat}"),
                            )
                            .into_response(),
                        );
                    };
                    let list: Vec<ManagedAccount> = d
                        .accounts
                        .iter()
                        .filter(|a| normalize_platform_id(&a.platform) == Some(norm_plat))
                        .cloned()
                        .collect();
                    (
                        list,
                        norm_plat.to_string(),
                        platform_display_name(norm_plat).to_string(),
                    )
                }
                "all" => (d.accounts.clone(), "all".to_string(), "全部平台".to_string()),
                other => {
                    return attach_no_store_headers(
                        err_json(
                            StatusCode::BAD_REQUEST,
                            format!("不支持的导出范围: {other}（支持 selected / platform / all）"),
                        )
                        .into_response(),
                    );
                }
            };

        if req.only_valid {
            filtered.retain(|a| {
                !a.status.eq_ignore_ascii_case("revoked")
                    && !a.status.eq_ignore_ascii_case("banned")
                    && !a.status.eq_ignore_ascii_case("verify_required")
                    && !a.status.eq_ignore_ascii_case("region_blocked")
            });
        }
        (filtered, d.nodes.clone(), active, slug, label)
    };

    if selected_accounts.is_empty() {
        return attach_no_store_headers(
            err_json(
                StatusCode::BAD_REQUEST,
                "当前筛选条件下没有可导出的账号（请检查勾选状态或「仅导出有效号」开关）。",
            )
            .into_response(),
        );
    }

    let opts = AccountExportOptions {
        format,
        secret_level,
        delimiter: req.delimiter.unwrap_or_else(|| "----".to_string()),
        include_short_lived_access_token: req.include_access_token,
        mask_emails_in_redacted: req.mask_emails,
        passphrase: req.passphrase,
    };

    let rendered = match export_accounts_bundle(&selected_accounts, &nodes, &active_ids, &opts) {
        Ok(r) => r,
        Err(msg) => {
            return attach_no_store_headers(
                err_json(StatusCode::BAD_REQUEST, msg).into_response(),
            );
        }
    };

    let mut file_name = build_safe_export_filename(&scope_slug, format);
    let mut saved_path: Option<String> = None;

    if req.save_to_disk {
        let dir = match resolve_account_export_dir(&coord) {
            Ok(d) => d,
            Err(e) => {
                return attach_no_store_headers(
                    err_json(StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
                );
            }
        };
        match write_export_file_safely(&dir, &file_name, &rendered.content) {
            Ok((actual_name, full_path)) => {
                file_name = actual_name;
                saved_path = Some(full_path.to_string_lossy().into_owned());
            }
            Err(e) => {
                return attach_no_store_headers(
                    err_json(StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
                );
            }
        }
    }

    if saved_path.is_some() || !req.preview_only {
        let action_desc = if saved_path.is_some() {
            "导出并保存至本机"
        } else {
            "导出并复制账号内容"
        };
        HubEventLogger::default_logger().info(
            "ACCOUNT",
            format!(
                "{action_desc}：范围={scope_label} · 数量={} · 格式={} · 级别={}",
                rendered.count,
                rendered.format.as_str(),
                rendered.secret_level.as_str()
            ),
        );
    }

    attach_no_store_headers(
        ok_json(json!({
            "ok": true,
            "count": rendered.count,
            "format": rendered.format.as_str(),
            "secretLevel": rendered.secret_level.as_str(),
            "fileName": file_name,
            "savedPath": saved_path,
            "content": rendered.content,
            "maskedPreview": rendered.masked_preview,
        }))
        .into_response(),
    )
}

// ==================== 2. 在系统文件管理器定位刚导出的文件 ====================

pub async fn api_reveal_exported_account_file(
    State(coord): State<Arc<HubCoordinator>>,
    headers: HeaderMap,
    Json(req): Json<RevealExportFileRequest>,
) -> Response {
    if let Err(resp) = check_same_origin_header(&headers) {
        return resp;
    }
    let clean = req.file_name.trim();
    if !is_safe_export_filename(clean) {
        return err_json(StatusCode::BAD_REQUEST, "非法导出文件名，已拒绝访问。").into_response();
    }
    let dir = match resolve_account_export_dir(&coord) {
        Ok(d) => d,
        Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    };
    let target = dir.join(clean);
    if !target.is_file() {
        return err_json(StatusCode::NOT_FOUND, "导出文件不存在或已被移动。").into_response();
    }
    match reveal_file_in_os_shell(&target) {
        Ok(()) => ok_json(json!({
            "ok": true,
            "path": target.to_string_lossy(),
        }))
        .into_response(),
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

// ==================== 3. 导入预处理（.aphbak 口令解密 + 跨平台无损包识别） ====================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleSourceKind {
    /// APH 标准明文无损备份包 (`aph-accounts-bundle-v1`)
    AphBackup,
    /// APH 口令加密备份包 (`.aphbak`)
    AphEncryptedBackup,
    /// 外部多平台凭据导出包（如 Sub2API 风格 `accounts[].credentials`）
    ExternalAccountsExport,
}

impl BundleSourceKind {
    pub fn is_encrypted(self) -> bool {
        matches!(self, Self::AphEncryptedBackup)
    }

    pub fn is_external(self) -> bool {
        matches!(self, Self::ExternalAccountsExport)
    }
}

pub enum ImportPreprocessOutcome {
    /// 识别到 `.aphbak` 加密信封但未输入口令
    NeedsPassphrase,
    /// 口令解密失败或信封损坏
    DecryptError(String),
    /// 识别为跨平台结构化导出包（APH 备份包或外部 `accounts[].credentials` 导出包）
    CrossPlatformBundle {
        items: Vec<CrossPlatformBundleItem>,
        source_kind: BundleSourceKind,
    },
    /// 普通导入文本（继续走原平台单行/JSON 解析器）
    StandardText(String),
}

pub fn preprocess_import_payload(
    raw_text: &str,
    passphrase: Option<&str>,
    fallback_platform: &str,
) -> ImportPreprocessOutcome {
    let mut effective_text = raw_text.to_string();
    let mut from_encrypted = false;

    if is_encrypted_accounts_aphbak(&effective_text) {
        let pass = passphrase.map(str::trim).unwrap_or("");
        if pass.is_empty() {
            return ImportPreprocessOutcome::NeedsPassphrase;
        }
        match decrypt_accounts_aphbak(&effective_text, passphrase.unwrap_or("")) {
            Ok(plain) => {
                effective_text = plain;
                from_encrypted = true;
            }
            Err(e) => return ImportPreprocessOutcome::DecryptError(e),
        }
    }

    if let Some(items) = parse_aph_accounts_bundle(&effective_text, fallback_platform) {
        return ImportPreprocessOutcome::CrossPlatformBundle {
            items,
            source_kind: if from_encrypted {
                BundleSourceKind::AphEncryptedBackup
            } else {
                BundleSourceKind::AphBackup
            },
        };
    }

    if let Some(items) = parse_external_accounts_bundle(&effective_text, fallback_platform) {
        return ImportPreprocessOutcome::CrossPlatformBundle {
            items,
            source_kind: BundleSourceKind::ExternalAccountsExport,
        };
    }

    ImportPreprocessOutcome::StandardText(effective_text)
}

/// 生成跨平台备份包 / `.aphbak` 加密包 / 外部多平台导出包的预览响应
pub fn build_bundle_preview_response(
    items: &[CrossPlatformBundleItem],
    source_kind: BundleSourceKind,
) -> ApiResult {
    let valid_count = items.iter().filter(|i| i.valid).count();
    let credential_count = items
        .iter()
        .filter(|i| {
            i.account_password.is_some()
                || i.totp_secret.is_some()
                || i.recovery_email.is_some()
                || i.api_key.is_some()
        })
        .count();
    let mut platform_set = Vec::new();
    for item in items {
        if item.valid && normalize_platform_id(&item.platform).is_some() {
            if !platform_set.contains(&item.platform) {
                platform_set.push(item.platform.clone());
            }
        }
    }
    let preview: Vec<Value> = items
        .iter()
        .map(|i| {
            let platform_name = if normalize_platform_id(&i.platform).is_some() {
                platform_display_name(&i.platform).to_string()
            } else {
                i.platform.clone()
            };
            json!({
                "lineNumber": i.line_number,
                "platform": i.platform,
                "platformName": platform_name,
                "email": i.email,
                "label": i.label,
                "authMode": i.auth_mode,
                "valid": i.valid,
                "error": i.error,
                "hasRefreshToken": i.refresh_token.is_some(),
                "hasAccessToken": i.access_token.is_some(),
                "hasApiKey": i.api_key.is_some(),
                "hasPassword": i.account_password.is_some(),
                "hasRecoveryEmail": i.recovery_email.is_some(),
                "hasTotp": i.totp_secret.is_some(),
            })
        })
        .collect();
    ok_json(json!({
        "total": items.len(),
        "validCount": valid_count,
        "credentialCount": credential_count,
        "isBundle": true,
        "encryptedBackup": source_kind.is_encrypted(),
        "requiresPassphrase": false,
        "platforms": platform_set,
        "items": preview,
    }))
}

/// 执行 `aph-accounts-bundle-v1`（含 `.aphbak` 解密后）及外部 `accounts[].credentials` 导出包跨平台分发导入
pub async fn import_cross_platform_bundle(
    coord: Arc<HubCoordinator>,
    current_platform: &str,
    items: Vec<CrossPlatformBundleItem>,
    req: &AccountImportRtRequest,
    source_kind: BundleSourceKind,
) -> ApiResult {
    if items.is_empty() {
        return err_json(StatusCode::BAD_REQUEST, "备份包中没有可导入的账号条目。");
    }

    let from_encrypted = source_kind.is_encrypted();
    let is_external = source_kind.is_external();
    let skip_verify = req.skip_verify.unwrap_or(false);
    let label_prefix = req
        .label_prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut imported = 0usize;
    let mut failed = 0usize;
    let mut results = Vec::with_capacity(items.len());
    let mut touched_platforms: Vec<String> = Vec::new();
    let mut agy_oauth_candidates_res: Option<
        Result<Vec<aph_apps::OAuthClientConfig>, aph_apps::OAuthError>,
    > = None;

    for (idx, item) in items.into_iter().enumerate() {
        if !item.valid {
            failed += 1;
            results.push(json!({
                "lineNumber": item.line_number,
                "platform": item.platform,
                "ok": false,
                "email": item.email,
                "message": item.error.unwrap_or_else(|| "缺少有效凭据".to_string()),
            }));
            continue;
        }

        let target_platform = match normalize_platform_id(&item.platform) {
            Some(p) => p,
            None => {
                failed += 1;
                results.push(json!({
                    "lineNumber": item.line_number,
                    "platform": item.platform,
                    "ok": false,
                    "email": item.email,
                    "message": format!("不支持的目标平台标识: {}", item.platform),
                }));
                continue;
            }
        };
        let seat_id = platform_primary_seat_id(target_platform);
        let route_res = resolve_route_for_seat(&coord, seat_id, req.bound_node_id.as_deref());

        let mut meta = item.provider_meta.clone();
        let raw_base = item
            .api_base_url
            .as_deref()
            .or_else(|| meta.get("api_base_url").map(String::as_str))
            .map(str::to_string);
        if let Some(base) = raw_base {
            match validate_custom_api_base_url(&base) {
                Ok(norm) => {
                    meta.insert("api_base_url".to_string(), norm);
                }
                Err(msg) => {
                    failed += 1;
                    results.push(json!({
                        "lineNumber": item.line_number,
                        "platform": target_platform,
                        "ok": false,
                        "email": item.email,
                        "message": msg,
                    }));
                    continue;
                }
            }
        }

        let mut email = item.email.clone();
        let mut display_name = item.display_name.clone();
        let mut access_token = item.access_token.clone();
        let mut refresh_token = item.refresh_token.clone();
        let mut id_token = item.id_token.clone();
        let mut expiry_ts = item.expiry_timestamp;
        let is_api_key = item.auth_mode.eq_ignore_ascii_case("api_key");
        let mut plan_tier = item.plan_tier.clone().or_else(|| {
            if is_api_key {
                Some("API KEY".to_string())
            } else {
                None
            }
        });
        let mut quota_snap = item.quota.clone();
        let mut status = if is_api_key {
            "valid".to_string()
        } else if is_external {
            "unverified".to_string()
        } else if access_token.is_some() || !skip_verify {
            "valid".to_string()
        } else {
            "unverified".to_string()
        };
        let mut refreshed_ok = false;

        // OAuth 在线验活：
        // - APH 自身备份包允许离线灾备无损还原（失败不丢备份字段）
        // - 外部导出包在未勾选跳过验活时执行严格验活，失败不假阳性标为 valid 入库
        if !skip_verify && !is_api_key {
            let platform_supports_rt_refresh = matches!(
                target_platform,
                PLATFORM_ANTIGRAVITY
                    | PLATFORM_GEMINI_CLI
                    | PLATFORM_CODEX
                    | PLATFORM_CLAUDE
                    | PLATFORM_KIRO
                    | PLATFORM_CODEBUDDY
            );

            if let Some(rt) = refresh_token.clone() {
                let route_triple = match route_res.as_ref() {
                    Ok(r) => Some(r),
                    Err(route_err) => {
                        if is_external && platform_supports_rt_refresh {
                            failed += 1;
                            results.push(json!({
                                "lineNumber": item.line_number,
                                "platform": target_platform,
                                "ok": false,
                                "email": item.email,
                                "message": HubEventLogger::redact_secrets(route_err),
                            }));
                            continue;
                        }
                        None
                    }
                };

                if let Some((landing, relay, iso)) = route_triple {
                    if idx > 0 {
                        tokio::time::sleep(Duration::from_millis(600)).await;
                    }
                    let mut verify_err: Option<String> = None;
                    match target_platform {
                        PLATFORM_ANTIGRAVITY => {
                            let agy_res = agy_oauth_candidates_res
                                .get_or_insert_with(|| resolve_oauth_candidates(&coord));
                            match agy_res {
                                Ok(candidates) => {
                                    match refresh_token_auto_match(
                                        &coord,
                                        relay.as_ref(),
                                        landing,
                                        iso,
                                        candidates,
                                        &rt,
                                    )
                                    .await
                                    {
                                        Ok((tok, cfg)) => {
                                            let jwt_hint = tok
                                                .id_token
                                                .as_deref()
                                                .and_then(decode_jwt_email_unverified);
                                            let ui = fetch_google_userinfo(
                                                &coord.connector,
                                                relay.as_ref(),
                                                landing,
                                                iso,
                                                &cfg,
                                                &tok.access_token,
                                            )
                                            .await
                                            .ok();
                                            if email.is_none() {
                                                email = ui
                                                    .as_ref()
                                                    .map(|u| u.email.clone())
                                                    .or_else(|| {
                                                        jwt_hint.as_ref().map(|(e, _)| e.clone())
                                                    });
                                            }
                                            if display_name.is_none() {
                                                display_name = ui
                                                    .and_then(|u| u.display_name)
                                                    .or_else(|| jwt_hint.and_then(|(_, n)| n));
                                            }
                                            access_token = Some(tok.access_token);
                                            if tok.refresh_token.is_some() {
                                                refresh_token = tok.refresh_token;
                                            }
                                            if tok.id_token.is_some() {
                                                id_token = tok.id_token;
                                            }
                                            expiry_ts = Utc::now().timestamp() + tok.expires_in;
                                            status = "valid".to_string();
                                            refreshed_ok = true;
                                            if let Some(q) = best_effort_fetch_agy_quota(
                                                &coord,
                                                relay.as_ref(),
                                                landing,
                                                iso,
                                                access_token.as_deref(),
                                            )
                                            .await
                                            {
                                                if q.plan_tier.is_some() {
                                                    plan_tier = q.plan_tier.clone();
                                                }
                                                quota_snap = Some(q);
                                            }
                                        }
                                        Err(e) => {
                                            verify_err = Some(e.to_string());
                                        }
                                    }
                                }
                                Err(e) => {
                                    verify_err = Some(e.to_string());
                                }
                            }
                        }
                        PLATFORM_GEMINI_CLI => {
                            let pref_aud = id_token.as_deref().and_then(decode_jwt_aud_unverified);
                            match resolve_gemini_cli_oauth_candidates(&coord, pref_aud.as_deref()) {
                                Ok(candidates) => {
                                    match refresh_token_auto_match_with_cache(
                                        &coord,
                                        relay.as_ref(),
                                        landing,
                                        iso,
                                        &candidates,
                                        &rt,
                                        false,
                                    )
                                    .await
                                    {
                                        Ok((tok, cfg)) => {
                                            let jwt_hint = tok
                                                .id_token
                                                .as_deref()
                                                .and_then(decode_jwt_email_unverified);
                                            let ui = fetch_google_userinfo(
                                                &coord.connector,
                                                relay.as_ref(),
                                                landing,
                                                iso,
                                                &cfg,
                                                &tok.access_token,
                                            )
                                            .await
                                            .ok();
                                            if email.is_none() {
                                                email = ui
                                                    .as_ref()
                                                    .map(|u| u.email.clone())
                                                    .or_else(|| {
                                                        jwt_hint.as_ref().map(|(e, _)| e.clone())
                                                    });
                                            }
                                            if display_name.is_none() {
                                                display_name = ui
                                                    .and_then(|u| u.display_name)
                                                    .or_else(|| jwt_hint.and_then(|(_, n)| n));
                                            }
                                            access_token = Some(tok.access_token);
                                            if tok.refresh_token.is_some() {
                                                refresh_token = tok.refresh_token;
                                            }
                                            if tok.id_token.is_some() {
                                                id_token = tok.id_token;
                                            }
                                            expiry_ts = Utc::now().timestamp() + tok.expires_in;
                                            status = "valid".to_string();
                                            refreshed_ok = true;
                                            if let Some(q) = best_effort_fetch_agy_quota(
                                                &coord,
                                                relay.as_ref(),
                                                landing,
                                                iso,
                                                access_token.as_deref(),
                                            )
                                            .await
                                            {
                                                if q.plan_tier.is_some() {
                                                    plan_tier = q.plan_tier.clone();
                                                }
                                                quota_snap = Some(q);
                                            }
                                        }
                                        Err(e) => {
                                            verify_err = Some(e.to_string());
                                        }
                                    }
                                }
                                Err(e) => {
                                    verify_err = Some(e.to_string());
                                }
                            }
                        }
                        PLATFORM_CODEX => {
                            match refresh_codex_access_token(
                                &coord.connector,
                                relay.as_ref(),
                                landing,
                                iso,
                                &rt,
                                None,
                            )
                            .await
                            {
                                Ok(tok) => {
                                    let claims = extract_codex_jwt_claims(
                                        tok.id_token.as_deref(),
                                        Some(&tok.access_token),
                                    );
                                    if email.is_none() {
                                        email = claims.email;
                                    }
                                    if display_name.is_none() {
                                        display_name = claims.name;
                                    }
                                    if let Some(aid) = claims.chatgpt_account_id {
                                        meta.insert("chatgpt_account_id".to_string(), aid);
                                    }
                                    if let Some(until) = claims.subscription_active_until {
                                        meta.insert("subscription_active_until".to_string(), until);
                                    }
                                    if claims.plan_type.is_some() {
                                        plan_tier = claims.plan_type;
                                    }
                                    access_token = Some(tok.access_token);
                                    if tok.refresh_token.is_some() {
                                        refresh_token = tok.refresh_token;
                                    }
                                    if tok.id_token.is_some() {
                                        id_token = tok.id_token;
                                    }
                                    expiry_ts = Utc::now().timestamp() + tok.expires_in;
                                    status = "valid".to_string();
                                    refreshed_ok = true;
                                }
                                Err(e) => {
                                    verify_err = Some(e.to_string());
                                }
                            }
                        }
                        PLATFORM_CLAUDE => {
                            match refresh_claude_access_token(
                                &coord.connector,
                                relay.as_ref(),
                                landing,
                                iso,
                                &rt,
                                None,
                            )
                            .await
                            {
                                Ok((tok, resolved_email, org_uuid)) => {
                                    if email.is_none() {
                                        email = resolved_email;
                                    }
                                    if let Some(org) = org_uuid {
                                        meta.insert("org_uuid".to_string(), org);
                                    }
                                    access_token = Some(tok.access_token);
                                    if tok.refresh_token.is_some() {
                                        refresh_token = tok.refresh_token;
                                    }
                                    expiry_ts = Utc::now().timestamp() + tok.expires_in;
                                    status = "valid".to_string();
                                    refreshed_ok = true;
                                }
                                Err(e) => {
                                    verify_err = Some(e.to_string());
                                }
                            }
                        }
                        PLATFORM_KIRO => {
                            let reg = meta.get("idc_region").map(String::as_str);
                            let cid = item.extra_secrets.get("kiro_client_id").map(String::as_str);
                            let csec = item
                                .extra_secrets
                                .get("kiro_client_secret")
                                .map(String::as_str);
                            match refresh_kiro_access_token(
                                &coord.connector,
                                relay.as_ref(),
                                landing,
                                iso,
                                &rt,
                                reg,
                                cid,
                                csec,
                                None,
                            )
                            .await
                            {
                                Ok((at, rt_new, exp_in)) => {
                                    access_token = Some(at);
                                    if rt_new.is_some() {
                                        refresh_token = rt_new;
                                    }
                                    expiry_ts = Utc::now().timestamp() + exp_in;
                                    status = "valid".to_string();
                                    refreshed_ok = true;
                                }
                                Err(e) => {
                                    verify_err = Some(e.to_string());
                                }
                            }
                        }
                        PLATFORM_CODEBUDDY => {
                            let reg = normalize_codebuddy_region(
                                meta.get("region_edition").map(String::as_str),
                            );
                            match refresh_codebuddy_access_token(
                                &coord.connector,
                                relay.as_ref(),
                                landing,
                                iso,
                                &reg,
                                &rt,
                            )
                            .await
                            {
                                Ok(tok) => {
                                    access_token = Some(tok.access_token);
                                    if tok.refresh_token.is_some() {
                                        refresh_token = tok.refresh_token;
                                    }
                                    if let Some(d) = tok.domain {
                                        meta.insert("domain".to_string(), d);
                                    }
                                    expiry_ts = tok.expiry_timestamp;
                                    status = "valid".to_string();
                                    refreshed_ok = true;
                                }
                                Err(e) => {
                                    verify_err = Some(e.to_string());
                                }
                            }
                        }
                        _ => {}
                    }

                    if is_external {
                        if let Some(err_msg) = verify_err {
                            failed += 1;
                            results.push(json!({
                                "lineNumber": item.line_number,
                                "platform": target_platform,
                                "ok": false,
                                "email": item.email,
                                "message": HubEventLogger::redact_secrets(&err_msg),
                            }));
                            continue;
                        }
                    }

                    if target_platform != PLATFORM_ANTIGRAVITY
                        && target_platform != PLATFORM_GEMINI_CLI
                    {
                        if let Some(q) = best_effort_fetch_platform_quota(
                            &coord,
                            target_platform,
                            relay.as_ref(),
                            landing,
                            iso,
                            access_token.as_deref(),
                            &meta,
                        )
                        .await
                        {
                            if q.plan_tier.is_some() {
                                plan_tier = q.plan_tier.clone();
                            }
                            quota_snap = Some(q);
                            if is_external {
                                status = "valid".to_string();
                                refreshed_ok = true;
                            }
                        }
                    }
                }
            } else if is_external && access_token.is_some() {
                if let Ok((landing, relay, iso)) = route_res.as_ref() {
                    if let Some(q) = best_effort_fetch_platform_quota(
                        &coord,
                        target_platform,
                        relay.as_ref(),
                        landing,
                        iso,
                        access_token.as_deref(),
                        &meta,
                    )
                    .await
                    {
                        if q.plan_tier.is_some() {
                            plan_tier = q.plan_tier.clone();
                        }
                        quota_snap = Some(q);
                        status = "valid".to_string();
                        refreshed_ok = true;
                    }
                }
            }
        }

        let resolved_email = email
            .unwrap_or_else(|| format!("{target_platform}-{}@imported.local", new_short_hex(6)));
        let merged_label = match (item.label, label_prefix.as_ref()) {
            (Some(l), _) if !l.trim().is_empty() => Some(l),
            (_, Some(p)) => Some(p.clone()),
            _ => None,
        };

        let mut acct = ManagedAccount {
            id: format!("acct_{}", new_short_hex(8)),
            platform: target_platform.to_string(),
            email: resolved_email,
            display_name,
            label: merged_label,
            source: item.source.unwrap_or_else(|| {
                if is_api_key {
                    "api_key".to_string()
                } else {
                    "rt".to_string()
                }
            }),
            auth_mode: item.auth_mode,
            provider_meta: meta,
            plan_tier,
            membership_expires_at: item.membership_expires_at,
            quota: quota_snap,
            refresh_token,
            access_token,
            id_token,
            expiry_timestamp: expiry_ts,
            account_password: item.account_password,
            recovery_email: item.recovery_email,
            totp_secret: item.totp_secret,
            bound_node_id: req
                .bound_node_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            status,
            last_refreshed_at: if refreshed_ok {
                Some(Local::now().fixed_offset())
            } else {
                None
            },
            ..ManagedAccount::default()
        };
        if let Some(k) = item.api_key {
            acct.set_api_key_secret(Some(k));
        }
        for (ek, ev) in item.extra_secrets {
            acct.set_extra_secret_field(&ek, Some(ev));
        }

        let saved = {
            let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
            if is_generic_cli_api_key_platform(target_platform) {
                let has_active = d.accounts.iter().any(|a| {
                    normalize_platform_id(&a.platform) == Some(target_platform)
                        && a.provider_meta
                            .get("active_profile")
                            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
                });
                if !has_active {
                    acct.provider_meta
                        .insert("active_profile".to_string(), "true".to_string());
                }
            }
            let s = upsert_account_locked(&mut d.accounts, acct);
            let _ = coord.store.save(&d);
            s
        };

        if !touched_platforms.iter().any(|p| p == target_platform) {
            touched_platforms.push(target_platform.to_string());
        }
        imported += 1;
        let action_verb = if is_external { "已导入至" } else { "已还原至" };
        results.push(json!({
            "lineNumber": item.line_number,
            "platform": target_platform,
            "ok": true,
            "id": saved.id,
            "email": saved.email,
            "message": format!("{action_verb} {} 账号池", platform_display_name(target_platform)),
        }));
    }

    coord.bump_revision();
    let kind_label = match source_kind {
        BundleSourceKind::AphEncryptedBackup => ".aphbak 加密备份包",
        BundleSourceKind::AphBackup => "APH 账号备份包",
        BundleSourceKind::ExternalAccountsExport => "外部多平台账号导出包",
    };
    HubEventLogger::default_logger().info(
        "ACCOUNT",
        format!(
            "{kind_label}导入完成：成功 {imported} 条，失败 {failed} 条（涉及 {} 个平台）",
            touched_platforms.len()
        ),
    );

    let accounts = {
        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
        if current_platform == PLATFORM_ANTIGRAVITY {
            coord.build_account_pool_summary(&d).accounts
        } else {
            coord.build_platform_pool_summary(&d, current_platform).accounts
        }
    };

    ok_json(json!({
        "importedCount": imported,
        "failedCount": failed,
        "crossPlatform": true,
        "encryptedBackup": from_encrypted,
        "importedPlatforms": touched_platforms,
        "results": results,
        "accounts": accounts,
    }))
}
