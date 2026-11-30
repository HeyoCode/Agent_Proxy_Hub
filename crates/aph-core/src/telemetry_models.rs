//! Agent Proxy Hub 遥测、配额与用量统计大盘模型（与前端 TypeScript 字段 100% 一致）。

use chrono::{DateTime, FixedOffset, Local};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

fn now_local_fixed() -> DateTime<FixedOffset> {
    Local::now().fixed_offset()
}

fn default_log_source() -> String {
    "会话日志".to_string()
}

fn default_bound_node_name() -> String {
    "未绑定".to_string()
}

fn default_dash() -> String {
    "—".to_string()
}

fn default_range_today() -> String {
    "today".to_string()
}

fn default_tone_ok() -> String {
    "ok".to_string()
}

fn default_seat_codex() -> String {
    "codex".to_string()
}

fn default_source_external_cli() -> String {
    "external_cli".to_string()
}

fn default_source_local_estimate() -> String {
    "local_estimate".to_string()
}

fn default_warn_pct() -> i32 {
    65
}

fn default_critical_pct() -> i32 {
    85
}

fn default_headline_status() -> String {
    "配额稳态".to_string()
}

/// 模型百万 Token 定价规则（美元 / 1M Tokens）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPricingRule {
    #[serde(default)]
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
    #[serde(default)]
    pub is_custom: bool,
}

/// 单次 AI 模型调用记录（源自免解密本地会话日志或本地计量网关）
#[derive(Debug, Clone)]
pub struct UsageLogEntry {
    pub id: String,
    pub timestamp: DateTime<FixedOffset>,
    pub app_name: String,
    pub source: String,
    pub model: String,
    pub effective_input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub duration_seconds: f64,
    pub first_token_seconds: Option<f64>,
    pub tokens_per_second: Option<f64>,
    pub cost_usd: Option<f64>,
    pub cache_saved_usd: f64,
    pub is_priced: bool,
    pub workspace: Option<String>,
    pub conversation_id: Option<String>,
}

impl Default for UsageLogEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            timestamp: now_local_fixed(),
            app_name: String::new(),
            source: default_log_source(),
            model: String::new(),
            effective_input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            duration_seconds: 0.0,
            first_token_seconds: None,
            tokens_per_second: None,
            cost_usd: None,
            cache_saved_usd: 0.0,
            is_priced: false,
            workspace: None,
            conversation_id: None,
        }
    }
}

impl UsageLogEntry {
    pub fn total_tokens(&self) -> i64 {
        self.effective_input_tokens
            + self.output_tokens
            + self.cache_read_tokens
            + self.cache_write_tokens
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageLogEntryWire {
    #[serde(default)]
    id: String,
    #[serde(default = "now_local_fixed")]
    timestamp: DateTime<FixedOffset>,
    #[serde(default)]
    app_name: String,
    #[serde(default = "default_log_source")]
    source: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    effective_input_tokens: i64,
    #[serde(default)]
    output_tokens: i64,
    #[serde(default)]
    cache_read_tokens: i64,
    #[serde(default)]
    cache_write_tokens: i64,
    #[serde(default)]
    total_tokens: i64,
    #[serde(default)]
    duration_seconds: f64,
    #[serde(default)]
    first_token_seconds: Option<f64>,
    #[serde(default)]
    tokens_per_second: Option<f64>,
    #[serde(default)]
    cost_usd: Option<f64>,
    #[serde(default)]
    cache_saved_usd: f64,
    #[serde(default)]
    is_priced: bool,
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    conversation_id: Option<String>,
}

impl Serialize for UsageLogEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = UsageLogEntryWire {
            id: self.id.clone(),
            timestamp: self.timestamp,
            app_name: self.app_name.clone(),
            source: self.source.clone(),
            model: self.model.clone(),
            effective_input_tokens: self.effective_input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            total_tokens: self.total_tokens(),
            duration_seconds: self.duration_seconds,
            first_token_seconds: self.first_token_seconds,
            tokens_per_second: self.tokens_per_second,
            cost_usd: self.cost_usd,
            cache_saved_usd: self.cache_saved_usd,
            is_priced: self.is_priced,
            workspace: self.workspace.clone(),
            conversation_id: self.conversation_id.clone(),
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for UsageLogEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let w = UsageLogEntryWire::deserialize(deserializer)?;
        Ok(Self {
            id: w.id,
            timestamp: w.timestamp,
            app_name: w.app_name,
            source: w.source,
            model: w.model,
            effective_input_tokens: w.effective_input_tokens,
            output_tokens: w.output_tokens,
            cache_read_tokens: w.cache_read_tokens,
            cache_write_tokens: w.cache_write_tokens,
            duration_seconds: w.duration_seconds,
            first_token_seconds: w.first_token_seconds,
            tokens_per_second: w.tokens_per_second,
            cost_usd: w.cost_usd,
            cache_saved_usd: w.cache_saved_usd,
            is_priced: w.is_priced,
            workspace: w.workspace,
            conversation_id: w.conversation_id,
        })
    }
}

/// 过去 365 天活跃热力图单元格
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyHeatmapCell {
    pub date: String,
    pub requests: i32,
    pub total_tokens: i64,
    pub cost_usd: f64,
    pub level: i32,
}

/// 本地代理隧道实时流量快照
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatTrafficSnapshot {
    #[serde(default)]
    pub seat_id: String,
    #[serde(default)]
    pub app_name: String,
    #[serde(default)]
    pub local_port: i32,
    #[serde(default = "default_bound_node_name")]
    pub bound_node_name: String,
    #[serde(default)]
    pub effective_node_name: Option<String>,
    #[serde(default = "default_dash")]
    pub exit_ip: String,
    #[serde(default)]
    pub active_connections: i64,
    #[serde(default)]
    pub total_connections: i64,
    #[serde(default)]
    pub bytes_tx: i64,
    #[serde(default)]
    pub bytes_rx: i64,
    #[serde(default)]
    pub bytes_tx_per_sec: i64,
    #[serde(default)]
    pub bytes_rx_per_sec: i64,
    #[serde(default)]
    pub sni_recovered_count: i64,
    #[serde(default)]
    pub kill_switch_blocked_count: i64,
    #[serde(default)]
    pub ipv6_blocked_count: i64,
}

impl Default for SeatTrafficSnapshot {
    fn default() -> Self {
        Self {
            seat_id: String::new(),
            app_name: String::new(),
            local_port: 0,
            bound_node_name: default_bound_node_name(),
            effective_node_name: None,
            exit_ip: default_dash(),
            active_connections: 0,
            total_connections: 0,
            bytes_tx: 0,
            bytes_rx: 0,
            bytes_tx_per_sec: 0,
            bytes_rx_per_sec: 0,
            sni_recovered_count: 0,
            kill_switch_blocked_count: 0,
            ipv6_blocked_count: 0,
        }
    }
}

/// 趋势图时间桶
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBucketPoint {
    pub label: String,
    pub requests: i32,
    pub total_tokens: i64,
    pub effective_input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_hit_rate: f64,
    pub cost_usd: f64,
}

/// 按模型维度聚合汇总
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageSummary {
    pub model: String,
    pub requests: i32,
    pub effective_input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub total_tokens: i64,
    pub cache_hit_rate: f64,
    pub avg_tokens_per_second: f64,
    pub cost_usd: f64,
    pub has_pricing: bool,
}

/// 应用用量与代理专线流量二维合并视图
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUsageAndProxySummary {
    pub app_name: String,
    pub requests: i32,
    pub total_tokens: i64,
    pub cache_hit_rate: f64,
    pub cost_usd: f64,
    pub seat_port: Option<String>,
    pub bound_node_name: Option<String>,
    pub exit_ip: Option<String>,
    pub proxy_connections: i64,
    pub bytes_tx: i64,
    pub bytes_rx: i64,
}

/// 统计页大盘聚合结果
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageDashboardResponse {
    #[serde(default = "default_range_today")]
    pub range: String,
    #[serde(default)]
    pub last_synced_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub scanned_files_count: i32,
    #[serde(default)]
    pub sync_elapsed_ms: i64,

    #[serde(default)]
    pub total_cost_usd: f64,
    #[serde(default)]
    pub total_cache_saved_usd: f64,
    #[serde(default)]
    pub total_requests: i32,
    #[serde(default)]
    pub total_tokens: i64,
    #[serde(default)]
    pub effective_input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_write_tokens: i64,
    #[serde(default)]
    pub cache_hit_rate: f64,
    #[serde(default)]
    pub priced_requests: i32,
    #[serde(default)]
    pub unpriced_requests: i32,

    #[serde(default)]
    pub active_days_last_year: i32,
    #[serde(default)]
    pub activity_heatmap: Vec<DailyHeatmapCell>,

    #[serde(default)]
    pub total_proxy_tx_bytes: i64,
    #[serde(default)]
    pub total_proxy_rx_bytes: i64,
    #[serde(default)]
    pub total_proxy_tx_bytes_per_sec: i64,
    #[serde(default)]
    pub total_proxy_rx_bytes_per_sec: i64,
    #[serde(default)]
    pub total_proxy_connections: i64,

    #[serde(default)]
    pub app_chips: Vec<AppFilterChip>,
    #[serde(default)]
    pub available_models: Vec<String>,

    #[serde(default)]
    pub timeline: Vec<UsageBucketPoint>,
    #[serde(default)]
    pub logs: Vec<UsageLogEntry>,
    #[serde(default)]
    pub total_logs_count: i32,
    #[serde(default)]
    pub page: i32,
    #[serde(default)]
    pub page_size: i32,
    #[serde(default)]
    pub model_breakdown: Vec<ModelUsageSummary>,
    #[serde(default)]
    pub app_and_proxy_breakdown: Vec<AppUsageAndProxySummary>,
    #[serde(default)]
    pub workspace_breakdown: Vec<WorkspaceUsageSummary>,
    #[serde(default)]
    pub quota: Option<QuotaOverviewDto>,
}

impl Default for UsageDashboardResponse {
    fn default() -> Self {
        Self {
            range: default_range_today(),
            last_synced_at: None,
            scanned_files_count: 0,
            sync_elapsed_ms: 0,
            total_cost_usd: 0.0,
            total_cache_saved_usd: 0.0,
            total_requests: 0,
            total_tokens: 0,
            effective_input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cache_hit_rate: 0.0,
            priced_requests: 0,
            unpriced_requests: 0,
            active_days_last_year: 0,
            activity_heatmap: Vec::new(),
            total_proxy_tx_bytes: 0,
            total_proxy_rx_bytes: 0,
            total_proxy_tx_bytes_per_sec: 0,
            total_proxy_rx_bytes_per_sec: 0,
            total_proxy_connections: 0,
            app_chips: Vec::new(),
            available_models: Vec::new(),
            timeline: Vec::new(),
            logs: Vec::new(),
            total_logs_count: 0,
            page: 1,
            page_size: 20,
            model_breakdown: Vec::new(),
            app_and_proxy_breakdown: Vec::new(),
            workspace_breakdown: Vec::new(),
            quota: None,
        }
    }
}

/// 从本地会话日志提取的原生速率限制快照
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexRateLimitSnapshot {
    #[serde(default = "default_seat_codex")]
    pub seat_key: String,
    #[serde(default = "now_local_fixed")]
    pub timestamp: DateTime<FixedOffset>,
    #[serde(default)]
    pub plan_type: Option<String>,
    #[serde(default)]
    pub primary_used_percent: Option<f64>,
    #[serde(default)]
    pub primary_window_minutes: Option<i32>,
    #[serde(default)]
    pub primary_resets_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub secondary_used_percent: Option<f64>,
    #[serde(default)]
    pub secondary_window_minutes: Option<i32>,
    #[serde(default)]
    pub secondary_resets_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub has_credits: bool,
    #[serde(default)]
    pub unlimited_credits: bool,
    #[serde(default)]
    pub credits_balance: Option<f64>,
}

/// 自适应单个配额窗口槽位
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindowDto {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub window_minutes: i32,
    #[serde(default)]
    pub used_percent: Option<f64>,
    #[serde(default)]
    pub used_display: String,
    #[serde(default)]
    pub sub_display: Option<String>,
    #[serde(default)]
    pub resets_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub is_native_server_percent: bool,
    #[serde(default = "default_tone_ok")]
    pub tone: String,
}

impl Default for QuotaWindowDto {
    fn default() -> Self {
        Self {
            key: String::new(),
            label: String::new(),
            window_minutes: 0,
            used_percent: None,
            used_display: String::new(),
            sub_display: None,
            resets_at: None,
            is_native_server_percent: false,
            tone: default_tone_ok(),
        }
    }
}

/// 外部 JSON CLI 适配器或 Claude OAuth 实时拉取的配额快照
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveQuotaSnapshot {
    #[serde(default)]
    pub seat_id: String,
    #[serde(default = "default_source_external_cli")]
    pub source_kind: String,
    #[serde(default)]
    pub plan_badge: Option<String>,
    #[serde(default)]
    pub credits_badge: Option<String>,
    #[serde(default)]
    pub windows: Vec<QuotaWindowDto>,
    #[serde(default = "now_local_fixed")]
    pub fetched_at: DateTime<FixedOffset>,
    #[serde(default)]
    pub error: Option<String>,
}

/// 单个活跃 AI 席位的动态配额微卡
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentQuotaCardDto {
    #[serde(default)]
    pub seat_id: String,
    #[serde(default)]
    pub app_name: String,
    #[serde(default)]
    pub plan_badge: Option<String>,
    #[serde(default)]
    pub credits_badge: Option<String>,
    #[serde(default = "default_source_local_estimate")]
    pub source_kind: String,
    #[serde(default)]
    pub provider_error: Option<String>,
    #[serde(default)]
    pub live_fetched_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub is_running: bool,
    #[serde(default)]
    pub show_cost_mode: bool,
    #[serde(default)]
    pub today_cost_usd: f64,
    #[serde(default)]
    pub today_requests: i32,
    #[serde(default)]
    pub today_tokens: i64,
    #[serde(default)]
    pub today_effective_input_tokens: i64,
    #[serde(default)]
    pub today_output_tokens: i64,
    #[serde(default)]
    pub today_cache_hit_rate: f64,
    #[serde(default)]
    pub latest_context_tokens: i64,
    #[serde(default)]
    pub today_cache_saved_usd: f64,
    #[serde(default)]
    pub reset_since: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub windows: Vec<QuotaWindowDto>,
    #[serde(default = "default_tone_ok")]
    pub highest_tone: String,
    #[serde(default)]
    pub max_used_percent: f64,
}

impl Default for AgentQuotaCardDto {
    fn default() -> Self {
        Self {
            seat_id: String::new(),
            app_name: String::new(),
            plan_badge: None,
            credits_badge: None,
            source_kind: default_source_local_estimate(),
            provider_error: None,
            live_fetched_at: None,
            is_running: false,
            show_cost_mode: false,
            today_cost_usd: 0.0,
            today_requests: 0,
            today_tokens: 0,
            today_effective_input_tokens: 0,
            today_output_tokens: 0,
            today_cache_hit_rate: 0.0,
            latest_context_tokens: 0,
            today_cache_saved_usd: 0.0,
            reset_since: None,
            windows: Vec::new(),
            highest_tone: default_tone_ok(),
            max_used_percent: 0.0,
        }
    }
}

/// 订阅源或分组导入池聚合流量额度与到期卡片
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionTrafficCardDto {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub is_managed_subscription: bool,
    #[serde(default)]
    pub auto_refresh_hours: i32,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub node_count: i32,
    #[serde(default)]
    pub info_entry_count: i32,
    #[serde(default)]
    pub used_bytes: Option<i64>,
    #[serde(default)]
    pub total_bytes: Option<i64>,
    #[serde(default)]
    pub remaining_bytes: Option<i64>,
    #[serde(default)]
    pub used_percent: Option<f64>,
    #[serde(default)]
    pub remaining_percent: Option<f64>,
    #[serde(default)]
    pub expire_at: Option<DateTime<FixedOffset>>,
    #[serde(default)]
    pub remaining_days: Option<i32>,
    #[serde(default)]
    pub reset_in_days: Option<i32>,
    #[serde(default = "default_tone_ok")]
    pub tone: String,
}

impl Default for SubscriptionTrafficCardDto {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            group: String::new(),
            is_managed_subscription: false,
            auto_refresh_hours: 0,
            last_error: None,
            node_count: 0,
            info_entry_count: 0,
            used_bytes: None,
            total_bytes: None,
            remaining_bytes: None,
            used_percent: None,
            remaining_percent: None,
            expire_at: None,
            remaining_days: None,
            reset_in_days: None,
            tone: default_tone_ok(),
        }
    }
}

/// 全局与多 Agent 自适应配额、预算护栏及订阅流量总览
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaOverviewDto {
    #[serde(default)]
    pub daily_spent_usd: f64,
    #[serde(default)]
    pub daily_budget_usd: f64,
    #[serde(default)]
    pub daily_used_percent: Option<f64>,
    #[serde(default)]
    pub monthly_spent_usd: f64,
    #[serde(default)]
    pub monthly_budget_usd: f64,
    #[serde(default)]
    pub monthly_used_percent: Option<f64>,
    #[serde(default)]
    pub burn_rate_usd_per_hour: f64,
    #[serde(default)]
    pub today_cache_saved_usd: f64,
    #[serde(default)]
    pub cache_savings_ratio_percent: f64,
    #[serde(default)]
    pub today_total_tokens: i64,
    #[serde(default)]
    pub week_total_tokens: i64,
    #[serde(default)]
    pub today_total_requests: i32,
    #[serde(default)]
    pub week_total_requests: i32,
    #[serde(default)]
    pub today_cache_hit_rate: f64,
    #[serde(default = "default_warn_pct")]
    pub warn_percent: i32,
    #[serde(default = "default_critical_pct")]
    pub critical_percent: i32,
    #[serde(default = "default_headline_status")]
    pub headline_status: String,
    #[serde(default = "default_tone_ok")]
    pub headline_tone: String,
    #[serde(default)]
    pub active_agents: Vec<AgentQuotaCardDto>,
    #[serde(default)]
    pub traffic_pools: Vec<SubscriptionTrafficCardDto>,
}

impl Default for QuotaOverviewDto {
    fn default() -> Self {
        Self {
            daily_spent_usd: 0.0,
            daily_budget_usd: 0.0,
            daily_used_percent: None,
            monthly_spent_usd: 0.0,
            monthly_budget_usd: 0.0,
            monthly_used_percent: None,
            burn_rate_usd_per_hour: 0.0,
            today_cache_saved_usd: 0.0,
            cache_savings_ratio_percent: 0.0,
            today_total_tokens: 0,
            week_total_tokens: 0,
            today_total_requests: 0,
            week_total_requests: 0,
            today_cache_hit_rate: 0.0,
            warn_percent: default_warn_pct(),
            critical_percent: default_critical_pct(),
            headline_status: default_headline_status(),
            headline_tone: default_tone_ok(),
            active_agents: Vec::new(),
            traffic_pools: Vec::new(),
        }
    }
}

/// 按项目工作区聚合的成本与算力排行
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceUsageSummary {
    pub workspace: String,
    pub requests: i32,
    pub total_tokens: i64,
    pub cost_usd: f64,
    pub top_app: String,
    pub top_model: String,
}

/// 单会话内工具调用频次分布
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolUsageItem {
    pub tool_name: String,
    pub calls: i32,
}

/// 单次对话轮次的上下文膨胀与工具审计明细
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationTurnAudit {
    pub turn_index: i32,
    pub timestamp: DateTime<FixedOffset>,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cumulative_context_tokens: i64,
    pub duration_seconds: f64,
    pub cost_usd: Option<f64>,
    pub tools_called: Vec<String>,
}

/// 单对话上下文轨迹与工具调用审计报告
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationAuditReport {
    pub conversation_id: String,
    pub app_name: String,
    pub workspace: Option<String>,
    pub file_path: Option<String>,
    pub total_turns: i32,
    pub peak_context_tokens: i64,
    pub total_cost_usd: f64,
    pub total_cache_saved_usd: f64,
    pub context_growth_ratio: f64,
    pub optimization_hint: Option<String>,
    pub tool_breakdown: Vec<ToolUsageItem>,
    pub turns: Vec<ConversationTurnAudit>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppFilterChip {
    pub name: String,
    pub count: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatsResult {
    pub synced_at: DateTime<FixedOffset>,
    pub scanned_files: i32,
    pub parsed_entries: i32,
    pub elapsed_ms: i64,
}
