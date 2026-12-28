//! REST API 请求与查询参数 DTO 定义（与前端 TypeScript 字段 100% 一致）。

use aph_core::ProxyProtocol;
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualNodeRequest {
    pub protocol: ProxyProtocol,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub group: String,
    pub host: String,
    pub port: i32,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub sni: Option<String>,
    #[serde(default)]
    pub allow_insecure: bool,
    #[serde(default)]
    pub extra: Option<HashMap<String, String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionFetchRequest {
    pub url: String,
    #[serde(default)]
    pub default_group: Option<String>,
    #[serde(default)]
    pub proxy_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionUpsertRequest {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    pub url: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub auto_refresh_hours: i32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchPreviewRequest {
    #[serde(default)]
    pub raw_text: String,
    #[serde(default = "default_socks5")]
    pub default_protocol: ProxyProtocol,
    #[serde(default)]
    pub default_group: String,
}

fn default_socks5() -> ProxyProtocol {
    ProxyProtocol::SOCKS5
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatUpdateRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub bound_node_id: Option<String>,
    #[serde(default)]
    pub relay_node_id: Option<String>,
    #[serde(default)]
    pub local_port: Option<i32>,
    #[serde(default)]
    pub kill_switch_enabled: Option<bool>,
    #[serde(default)]
    pub allow_same_group_failover: Option<bool>,
    #[serde(default)]
    pub expected_country_code: Option<String>,
    #[serde(default)]
    pub custom_no_proxy: Option<String>,
    #[serde(default)]
    pub custom_executable_path: Option<String>,
    #[serde(default)]
    pub acknowledge_drift: Option<bool>,
    #[serde(default)]
    pub is_hidden: Option<bool>,
    #[serde(default)]
    pub is_pinned: Option<bool>,
    #[serde(default)]
    pub sort_order: Option<i32>,
    #[serde(default)]
    pub fallback_node_id: Option<String>,
    #[serde(default)]
    pub dev_split_node_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReorderSeatsRequest {
    #[serde(default)]
    pub ordered_seat_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateInstanceRequest {
    pub base_seat_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub profile_dir: Option<String>,
    #[serde(default)]
    pub bound_node_id: Option<String>,
    #[serde(default)]
    pub extra_args: Option<String>,
    #[serde(default)]
    pub working_directory: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstanceRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub bound_node_id: Option<String>,
    #[serde(default)]
    pub kill_switch_enabled: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub extra_args: Option<String>,
    #[serde(default)]
    pub working_directory: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreferencesUpdateRequest {
    #[serde(default)]
    pub close_action: Option<String>,
    #[serde(default)]
    pub tray_left_click_action: Option<String>,
    #[serde(default)]
    pub mini_card_enabled: Option<bool>,
    #[serde(default)]
    pub mini_card_x: Option<i32>,
    #[serde(default)]
    pub mini_card_y: Option<i32>,
    #[serde(default)]
    pub web_dav_url: Option<String>,
    #[serde(default)]
    pub web_dav_username: Option<String>,
    #[serde(default)]
    pub web_dav_password: Option<String>,
    #[serde(default)]
    pub web_dav_sync_passphrase: Option<String>,
    #[serde(default)]
    pub web_dav_sync_accounts: Option<bool>,
    #[serde(default)]
    pub agy_oauth_client_id: Option<String>,
    #[serde(default)]
    pub agy_oauth_client_secret: Option<String>,
    #[serde(default)]
    pub seat_sort_mode: Option<String>,
    #[serde(default)]
    pub account_quota_refresh_minutes: Option<i32>,
    #[serde(default)]
    pub account_quota_refresh_all: Option<bool>,
    #[serde(default)]
    pub inactive_account_quota_refresh_minutes: Option<i32>,
    #[serde(default)]
    pub account_quota_smart_realtime: Option<bool>,
    #[serde(default)]
    pub language: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VersionJumpQuery {
    #[serde(default)]
    pub lang: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SingBoxImportRequest {
    pub local_path: String,
    #[serde(default)]
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebDavActionRequest {
    #[serde(default)]
    pub web_dav_url: Option<String>,
    #[serde(default)]
    pub web_dav_username: Option<String>,
    #[serde(default)]
    pub web_dav_password: Option<String>,
    #[serde(default)]
    pub passphrase: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToggleAllSeatsRequest {
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatTakeoverRequest {
    pub enabled: bool,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SingBoxInstallRequest {
    #[serde(default)]
    pub proxy_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SingBoxPathRequest {
    #[serde(default)]
    pub binary_path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IsolationUpdateRequest {
    #[serde(default)]
    pub locked_physical_nic_id: Option<String>,
    #[serde(default)]
    pub auto_bypass_virtual_nics: Option<bool>,
    #[serde(default)]
    pub tls_sni_recovery_enabled: Option<bool>,
    #[serde(default)]
    pub force_remote_dns: Option<bool>,
    #[serde(default)]
    pub direct_physical_doh_enabled: Option<bool>,
    #[serde(default)]
    pub doh_server_ip: Option<String>,
    #[serde(default)]
    pub global_kill_switch: Option<bool>,
    #[serde(default)]
    pub enable_ipv6: Option<bool>,
    #[serde(default)]
    pub auto_health_check_enabled: Option<bool>,
    #[serde(default)]
    pub auto_health_check_minutes: Option<i32>,
    #[serde(default)]
    pub inject_web_rtc_guard: Option<bool>,
    #[serde(default)]
    pub align_exit_timezone_on_launch: Option<bool>,
    #[serde(default)]
    pub external_network_enabled: Option<bool>,
    #[serde(default)]
    pub ipqs_api_key: Option<String>,
    #[serde(default)]
    pub ip_api_is_key: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingUpsertRequest {
    pub pattern: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub input_per_million: f64,
    #[serde(default)]
    pub output_per_million: f64,
    #[serde(default)]
    pub cache_read_per_million: f64,
    #[serde(default)]
    pub cache_write_per_million: f64,
}

// ==================== 查询参数结构 ====================

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ForceQuery {
    #[serde(default)]
    pub force: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RemoveNodesQuery {
    #[serde(default)]
    pub remove_nodes: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LimitQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CleanupDirQuery {
    #[serde(default)]
    pub cleanup_dir: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DashboardQuery {
    #[serde(default)]
    pub range: Option<String>,
    #[serde(default)]
    pub app_filter: Option<String>,
    #[serde(default)]
    pub model_filter: Option<String>,
    #[serde(default)]
    pub page: Option<i32>,
    #[serde(default)]
    pub page_size: Option<i32>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LogsQuery {
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub keyword: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckQuery {
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub force: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClearQuery {
    #[serde(default)]
    pub clear: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProxyUrlQuery {
    #[serde(default)]
    pub proxy_url: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStatusQuery {
    #[serde(default)]
    pub session_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountImportPreviewRequest {
    #[serde(default)]
    pub raw_text: String,
    /// 可选：当粘贴或上传 `.aphbak` 加密备份包时用于解密预览
    #[serde(default)]
    pub passphrase: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountImportRtRequest {
    #[serde(default)]
    pub raw_text: String,
    #[serde(default)]
    pub bound_node_id: Option<String>,
    #[serde(default)]
    pub label_prefix: Option<String>,
    /// 仅当未配置 OAuth Client 或离线测试时允许跳过远端换码验活
    #[serde(default)]
    pub skip_verify: Option<bool>,
    /// 可选：`.aphbak` 加密备份包解密口令
    #[serde(default)]
    pub passphrase: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountExportRequest {
    /// 导出范围："selected" | "platform" | "all"
    #[serde(default)]
    pub scope: String,
    /// 当 scope == "platform" 时指定的平台 ID
    #[serde(default)]
    pub platform: Option<String>,
    /// 当 scope == "selected" 时指定导出的账号 ID 列表
    #[serde(default)]
    pub account_ids: Vec<String>,
    /// 是否仅导出有效账号（排除 revoked / banned）
    #[serde(default)]
    pub only_valid: bool,
    /// 导出格式："json" | "txt" | "txt_tokens" | "csv" | "aphbak"
    #[serde(default)]
    pub format: String,
    /// 凭据敏感度级别："full" | "tokens_only" | "redacted"
    #[serde(default)]
    pub secret_level: String,
    /// TXT 分隔符："----" | "|"
    #[serde(default)]
    pub delimiter: Option<String>,
    /// 对有 RT 平台是否附带短期 Access Token
    #[serde(default)]
    pub include_access_token: bool,
    /// 安全脱敏台账模式下是否打码邮箱
    #[serde(default)]
    pub mask_emails: bool,
    /// `.aphbak` 加密包口令（至少 4 位）
    #[serde(default)]
    pub passphrase: Option<String>,
    /// 为 true 时服务端原子落盘至受控下载目录并返回路径
    #[serde(default)]
    pub save_to_disk: bool,
    /// 为 true 时表示前端弹窗实时预览，不重复写入审计日志（正式复制或保存落盘才记录）
    #[serde(default)]
    pub preview_only: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevealExportFileRequest {
    /// 仅接受服务端生成的受控导出文件名（严禁任意路径）
    pub file_name: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountUpdateRequest {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub plan_tier: Option<String>,
    #[serde(default)]
    pub clear_plan_tier: Option<bool>,
    #[serde(default)]
    pub membership_expires_at: Option<String>,
    #[serde(default)]
    pub clear_membership_expires_at: Option<bool>,
    #[serde(default)]
    pub bound_node_id: Option<String>,
    #[serde(default)]
    pub clear_bound_node: Option<bool>,
    #[serde(default)]
    pub account_password: Option<String>,
    #[serde(default)]
    pub clear_password: Option<bool>,
    #[serde(default)]
    pub recovery_email: Option<String>,
    #[serde(default)]
    pub clear_recovery_email: Option<bool>,
    #[serde(default)]
    pub totp_secret: Option<String>,
    #[serde(default)]
    pub clear_totp: Option<bool>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: Option<bool>,
    #[serde(default)]
    pub api_base_url: Option<String>,
    #[serde(default)]
    pub clear_api_base_url: Option<bool>,
    #[serde(default)]
    pub model_override: Option<String>,
    /// Claude Code API Key 中转鉴权变量名："ANTHROPIC_API_KEY"（默认）或 "ANTHROPIC_AUTH_TOKEN"（Bearer 中转兼容）
    #[serde(default)]
    pub claude_auth_env: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountSwitchRequest {
    #[serde(default)]
    pub auto_restart: Option<bool>,
    #[serde(default)]
    pub reset_usage_anchor: Option<bool>,
    #[serde(default)]
    pub sync_seat_node: Option<bool>,
    /// CLI 类应用可选：切号同时新开专线终端
    #[serde(default)]
    pub launch_terminal: Option<bool>,
    /// Gemini CLI / Copilot 可选：以独立目录（GEMINI_CLI_HOME / VS Code --user-data-dir）启动隔离会话
    #[serde(default)]
    pub isolated_home: Option<bool>,
    /// Cursor 可选：写 state.vscdb 前安全关闭运行中的 Cursor 进程（防止 SQLite WAL 锁）
    #[serde(default)]
    pub close_running_app: Option<bool>,
    /// 若目标账号需要 Google 验证或地区受限，默认在切号前无损拦截（不关闭当前窗口）；仅当用户确认强制切入时传 true
    #[serde(default)]
    pub force_switch: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountOAuthStartRequest {
    #[serde(default)]
    pub bound_node_id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub open_browser: Option<bool>,
    /// "oauth"（默认）| "device_code"（Codex / Copilot / Kiro AWS OIDC）
    #[serde(default)]
    pub mode: Option<String>,
    /// Kiro AWS OIDC 区域（默认 us-east-1）
    #[serde(default)]
    pub region: Option<String>,
    /// Kiro AWS Builder ID / 企业 IAM Identity Center Start URL
    #[serde(default)]
    pub start_url: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountAddApiKeyRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub api_base_url: Option<String>,
    #[serde(default)]
    pub model_override: Option<String>,
    #[serde(default)]
    pub bound_node_id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// Claude Code API Key 中转鉴权变量名："ANTHROPIC_API_KEY"（默认）或 "ANTHROPIC_AUTH_TOKEN"
    #[serde(default)]
    pub claude_auth_env: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountOAuthManualCallbackRequest {
    pub session_id: String,
    pub callback_input: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountOAuthCancelRequest {
    pub session_id: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TargetUrlQuery {
    #[serde(default)]
    pub target_url: Option<String>,
}
