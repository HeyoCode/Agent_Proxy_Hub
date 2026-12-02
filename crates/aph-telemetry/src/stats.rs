//! 双源融合用量统计与大盘聚合服务：
//! 融合「免解密 AI 会话日志统计」与「代理隧道实时流量归属」，提供：
//! - 365 天活跃热力图、时间轴分桶、模型/工作区/应用+代理多维汇总
//! - 自适应多规则配额、预算护栏、换号归零起点 (`reset_since`) 与订阅流量聚合
//! - 席位频率/手动排序引擎（严守时区偏移语义）

use crate::pricing::ModelPricingCatalog;
use crate::scanner::SessionLogScanner;
use aph_core::models::{AppSeat, HubStateDocument, QuotaBudgetSettings, SeatQuotaRule, SeatTakeoverStatus};
use aph_core::telemetry_models::{
    AgentQuotaCardDto, AppFilterChip, AppUsageAndProxySummary, CodexRateLimitSnapshot,
    ConversationAuditReport, DailyHeatmapCell, LiveQuotaSnapshot, ModelUsageSummary,
    QuotaOverviewDto, QuotaWindowDto, SeatTrafficSnapshot, SyncStatsResult, UsageBucketPoint,
    UsageDashboardResponse, UsageLogEntry, WorkspaceUsageSummary,
};
use aph_net::traffic_parser::SubscriptionTrafficParser;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, FixedOffset, Local, NaiveDate, TimeZone, Timelike};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

struct StatsState {
    entries: Vec<UsageLogEntry>,
    last_sync: Option<SyncStatsResult>,
}

/// 双源融合用量统计与配额大盘服务
pub struct UsageStatsService {
    scanner: Arc<SessionLogScanner>,
    pricing: Arc<ModelPricingCatalog>,
    state: Mutex<StatsState>,
    sync_exec_lock: Mutex<()>,
}

impl UsageStatsService {
    pub fn new(scanner: Arc<SessionLogScanner>, pricing: Arc<ModelPricingCatalog>) -> Self {
        Self {
            scanner,
            pricing,
            state: Mutex::new(StatsState {
                entries: Vec::new(),
                last_sync: None,
            }),
            sync_exec_lock: Mutex::new(()),
        }
    }

    pub fn scanner(&self) -> &Arc<SessionLogScanner> {
        &self.scanner
    }

    pub fn pricing(&self) -> &Arc<ModelPricingCatalog> {
        &self.pricing
    }

    /// 立即执行增量扫描并重新套用最新定价规则
    pub fn sync_now(&self) -> SyncStatsResult {
        let _exec_guard = self.sync_exec_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut parsed, info, has_changes) = self.scanner.scan_incremental_with_change_flag();
        let needs_apply = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            has_changes || st.last_sync.is_none()
        };

        if needs_apply {
            self.apply_pricing(&mut parsed);
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.entries = parsed;
            st.last_sync = Some(info.clone());
        } else {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.last_sync = Some(info.clone());
        }
        info
    }

    /// 仅根据当前定价目录重算内存中全部记录的成本与缓存节省金额
    pub fn recalculate_pricing(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.apply_pricing(&mut st.entries);
    }

    fn apply_pricing(&self, items: &mut [UsageLogEntry]) {
        for e in items {
            let (cost, saved, is_priced) = self.pricing.calculate_cost_and_savings(e);
            e.cost_usd = cost;
            e.cache_saved_usd = saved;
            e.is_priced = is_priced;
        }
    }

    /// 查询用量统计大盘（含热力图、时间轴、模型/工作区/应用+代理维度拆解及分页明细）
    #[allow(clippy::too_many_arguments)]
    pub fn query_dashboard(
        &self,
        range: &str,
        app_filter: Option<&str>,
        model_filter: Option<&str>,
        page: i32,
        page_size: i32,
        proxy_snapshots: &[SeatTrafficSnapshot],
        now_override: Option<DateTime<FixedOffset>>,
    ) -> UsageDashboardResponse {
        let needs_initial_sync = self
            .state
            .lock()
            .map(|st| st.last_sync.is_none())
            .unwrap_or(true);
        if needs_initial_sync {
            self.sync_now();
        }

        let (snapshot, sync_info) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.entries.clone(), st.last_sync.clone())
        };

        let now = now_override.unwrap_or_else(|| Local::now().fixed_offset());
        let offset = *now.offset();
        let cutoff: Option<DateTime<FixedOffset>> = match range {
            "today" => Some(start_of_day(now)),
            "24h" => Some(now - ChronoDuration::hours(24)),
            "7d" => Some(now - ChronoDuration::days(7)),
            "30d" => Some(now - ChronoDuration::days(30)),
            _ => None,
        };

        let in_range: Vec<UsageLogEntry> = match cutoff {
            Some(c) => snapshot
                .iter()
                .filter(|e| e.timestamp.with_timezone(&offset) >= c)
                .cloned()
                .collect(),
            None => snapshot.clone(),
        };

        let mut app_counts: HashMap<String, i32> = HashMap::new();
        for e in &in_range {
            *app_counts.entry(e.app_name.clone()).or_insert(0) += 1;
        }
        let mut app_chips: Vec<AppFilterChip> = app_counts
            .into_iter()
            .map(|(name, count)| AppFilterChip { name, count })
            .collect();
        app_chips.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));

        let mut model_seen: HashSet<String> = HashSet::new();
        let mut available_models: Vec<String> = Vec::new();
        for e in &in_range {
            if model_seen.insert(e.model.to_ascii_lowercase()) {
                available_models.push(e.model.clone());
            }
        }
        available_models.sort();

        let app_f = app_filter
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
        let model_f = model_filter
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));

        let mut filtered: Vec<UsageLogEntry> = in_range
            .iter()
            .filter(|e| {
                app_f.is_none_or(|af| e.app_name.eq_ignore_ascii_case(af))
                    && model_f.is_none_or(|mf| e.model.eq_ignore_ascii_case(mf))
            })
            .cloned()
            .collect();
        filtered.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));

        let eff_in: i64 = filtered.iter().map(|e| e.effective_input_tokens).sum();
        let out_tok: i64 = filtered.iter().map(|e| e.output_tokens).sum();
        let cache_read: i64 = filtered.iter().map(|e| e.cache_read_tokens).sum();
        let cache_write: i64 = filtered.iter().map(|e| e.cache_write_tokens).sum();
        let total_tokens = eff_in + out_tok + cache_read + cache_write;
        let cache_denom = eff_in + cache_write + cache_read;
        let cache_hit_rate = if cache_denom > 0 {
            round1(cache_read as f64 * 100.0 / cache_denom as f64)
        } else {
            0.0
        };
        let total_cost = round4(
            filtered
                .iter()
                .filter(|e| e.is_priced)
                .filter_map(|e| e.cost_usd)
                .sum(),
        );
        let total_cache_saved = round4(
            filtered
                .iter()
                .filter(|e| e.is_priced)
                .map(|e| e.cache_saved_usd)
                .sum(),
        );

        let heatmap_entries: Vec<&UsageLogEntry> = snapshot
            .iter()
            .filter(|e| {
                app_f.is_none_or(|af| e.app_name.eq_ignore_ascii_case(af))
                    && model_f.is_none_or(|mf| e.model.eq_ignore_ascii_case(mf))
            })
            .collect();
        let (heatmap_cells, active_days_last_year) =
            build_year_heatmap(&heatmap_entries, now.date_naive(), offset);

        let timeline = build_timeline(range, &filtered, now);

        // 模型维度聚合
        let mut by_model: HashMap<String, Vec<&UsageLogEntry>> = HashMap::new();
        for e in &filtered {
            by_model.entry(e.model.clone()).or_default().push(e);
        }
        let mut model_breakdown: Vec<ModelUsageSummary> = by_model
            .into_iter()
            .map(|(model, list)| {
                let m_in: i64 = list.iter().map(|x| x.effective_input_tokens).sum();
                let m_out: i64 = list.iter().map(|x| x.output_tokens).sum();
                let m_cr: i64 = list.iter().map(|x| x.cache_read_tokens).sum();
                let m_cw: i64 = list.iter().map(|x| x.cache_write_tokens).sum();
                let m_prompt = m_in + m_cw + m_cr;
                let speeds: Vec<f64> = list.iter().filter_map(|x| x.tokens_per_second).collect();
                let avg_tps = if speeds.is_empty() {
                    0.0
                } else {
                    round1(speeds.iter().sum::<f64>() / speeds.len() as f64)
                };
                ModelUsageSummary {
                    model,
                    requests: list.len() as i32,
                    effective_input_tokens: m_in,
                    output_tokens: m_out,
                    cache_read_tokens: m_cr,
                    total_tokens: m_in + m_out + m_cr + m_cw,
                    cache_hit_rate: if m_prompt > 0 {
                        round1(m_cr as f64 * 100.0 / m_prompt as f64)
                    } else {
                        0.0
                    },
                    avg_tokens_per_second: avg_tps,
                    cost_usd: round4(
                        list.iter()
                            .filter(|x| x.is_priced)
                            .filter_map(|x| x.cost_usd)
                            .sum(),
                    ),
                    has_pricing: list.iter().any(|x| x.is_priced),
                }
            })
            .collect();
        model_breakdown.sort_by(|a, b| b.total_tokens.cmp(&a.total_tokens));

        let app_and_proxy = merge_app_and_proxy_summaries(&in_range, proxy_snapshots);

        // 项目工作区成本排行（Top 12）
        let mut by_ws: HashMap<String, (String, Vec<&UsageLogEntry>)> = HashMap::new();
        for e in &filtered {
            if let Some(ws) = e.workspace.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                let key = ws.to_ascii_lowercase();
                by_ws
                    .entry(key)
                    .or_insert_with(|| (ws.to_string(), Vec::new()))
                    .1
                    .push(e);
            }
        }
        let mut workspace_breakdown: Vec<WorkspaceUsageSummary> = by_ws
            .into_values()
            .map(|(ws_name, list)| {
                let mut ac: HashMap<&str, usize> = HashMap::new();
                let mut mt: HashMap<&str, i64> = HashMap::new();
                for x in &list {
                    *ac.entry(x.app_name.as_str()).or_insert(0) += 1;
                    *mt.entry(x.model.as_str()).or_insert(0) += x.total_tokens();
                }
                let top_app = ac
                    .into_iter()
                    .max_by_key(|(_, c)| *c)
                    .map(|(k, _)| k.to_string())
                    .unwrap_or_default();
                let top_model = mt
                    .into_iter()
                    .max_by_key(|(_, t)| *t)
                    .map(|(k, _)| k.to_string())
                    .unwrap_or_default();
                WorkspaceUsageSummary {
                    workspace: ws_name,
                    requests: list.len() as i32,
                    total_tokens: list.iter().map(|x| x.total_tokens()).sum(),
                    cost_usd: round4(
                        list.iter()
                            .filter(|x| x.is_priced)
                            .filter_map(|x| x.cost_usd)
                            .sum(),
                    ),
                    top_app,
                    top_model,
                }
            })
            .collect();
        workspace_breakdown.sort_by(|a, b| {
            b.cost_usd
                .partial_cmp(&a.cost_usd)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.total_tokens.cmp(&a.total_tokens))
        });
        workspace_breakdown.truncate(12);

        let safe_size = page_size.clamp(10, 100) as usize;
        let safe_page = page.max(1) as usize;
        let skip = (safe_page - 1) * safe_size;
        let paged_logs: Vec<UsageLogEntry> = filtered
            .iter()
            .skip(skip)
            .take(safe_size)
            .cloned()
            .collect();

        let priced_requests = filtered.iter().filter(|e| e.is_priced).count() as i32;
        let unpriced_requests = filtered.len() as i32 - priced_requests;

        UsageDashboardResponse {
            range: range.to_string(),
            last_synced_at: sync_info.as_ref().map(|s| s.synced_at),
            scanned_files_count: sync_info.as_ref().map(|s| s.scanned_files).unwrap_or(0),
            sync_elapsed_ms: sync_info.as_ref().map(|s| s.elapsed_ms).unwrap_or(0),
            total_cost_usd: total_cost,
            total_cache_saved_usd: total_cache_saved,
            total_requests: filtered.len() as i32,
            total_tokens,
            effective_input_tokens: eff_in,
            output_tokens: out_tok,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            cache_hit_rate,
            priced_requests,
            unpriced_requests,
            active_days_last_year,
            activity_heatmap: heatmap_cells,
            total_proxy_tx_bytes: proxy_snapshots.iter().map(|s| s.bytes_tx).sum(),
            total_proxy_rx_bytes: proxy_snapshots.iter().map(|s| s.bytes_rx).sum(),
            total_proxy_tx_bytes_per_sec: proxy_snapshots.iter().map(|s| s.bytes_tx_per_sec).sum(),
            total_proxy_rx_bytes_per_sec: proxy_snapshots.iter().map(|s| s.bytes_rx_per_sec).sum(),
            total_proxy_connections: proxy_snapshots.iter().map(|s| s.total_connections).sum(),
            app_chips,
            available_models,
            timeline,
            logs: paged_logs,
            total_logs_count: filtered.len() as i32,
            page: safe_page as i32,
            page_size: safe_size as i32,
            model_breakdown,
            app_and_proxy_breakdown: app_and_proxy,
            workspace_breakdown,
            quota: None,
        }
    }

    pub fn get_conversation_audit(&self, conversation_id: &str) -> Option<ConversationAuditReport> {
        self.scanner
            .build_conversation_audit(conversation_id, &self.pricing)
    }

    /// 构建自适应多规则配额、预算护栏与订阅流量聚合总览
    #[allow(clippy::too_many_arguments)]
    pub fn build_quota_overview(
        &self,
        doc: &HubStateDocument,
        proxy_snapshots: &[SeatTrafficSnapshot],
        takeovers: Option<&[SeatTakeoverStatus]>,
        now_override: Option<DateTime<FixedOffset>>,
        entries_override: Option<&[UsageLogEntry]>,
        rate_limits_override: Option<&HashMap<String, CodexRateLimitSnapshot>>,
        live_quotas: Option<&HashMap<String, LiveQuotaSnapshot>>,
    ) -> QuotaOverviewDto {
        let needs_initial_sync = self
            .state
            .lock()
            .map(|st| st.last_sync.is_none())
            .unwrap_or(true);
        self.scanner.sync_extra_codex_profile_dirs(&doc.instances);
        if entries_override.is_none() && needs_initial_sync {
            self.sync_now();
        }

        let snapshot: Vec<UsageLogEntry> = match entries_override {
            Some(ov) => ov.to_vec(),
            None => self
                .state
                .lock()
                .map(|st| st.entries.clone())
                .unwrap_or_default(),
        };

        let owned_rate_limits;
        let rate_limits: &HashMap<String, CodexRateLimitSnapshot> = match rate_limits_override {
            Some(ov) => ov,
            None => {
                owned_rate_limits = self.scanner.get_latest_codex_rate_limits();
                &owned_rate_limits
            }
        };

        let now = now_override.unwrap_or_else(|| Local::now().fixed_offset());
        let offset = *now.offset();
        let quota_cfg = &doc.quota_settings;
        let warn_pct = quota_cfg.warn_percent.clamp(10, 98);
        let critical_pct = quota_cfg.critical_percent.clamp(warn_pct + 1, 99);

        let today_start = start_of_day(now);
        let month_start = start_of_month(now);
        let week_ago = now - ChronoDuration::days(7);

        let today_entries: Vec<&UsageLogEntry> = snapshot
            .iter()
            .filter(|e| e.timestamp.with_timezone(&offset) >= today_start)
            .collect();
        let month_entries: Vec<&UsageLogEntry> = snapshot
            .iter()
            .filter(|e| e.timestamp.with_timezone(&offset) >= month_start)
            .collect();
        let week_entries: Vec<&UsageLogEntry> = snapshot
            .iter()
            .filter(|e| e.timestamp.with_timezone(&offset) >= week_ago)
            .collect();

        let daily_spent = round4(
            today_entries
                .iter()
                .filter(|e| e.is_priced)
                .filter_map(|e| e.cost_usd)
                .sum(),
        );
        let monthly_spent = round4(
            month_entries
                .iter()
                .filter(|e| e.is_priced)
                .filter_map(|e| e.cost_usd)
                .sum(),
        );
        let today_saved = round4(
            today_entries
                .iter()
                .filter(|e| e.is_priced)
                .map(|e| e.cache_saved_usd)
                .sum(),
        );

        let today_total_tokens: i64 = today_entries.iter().map(|e| e.total_tokens()).sum();
        let week_total_tokens: i64 = week_entries.iter().map(|e| e.total_tokens()).sum();
        let today_total_requests = today_entries.len() as i32;
        let week_total_requests = week_entries.len() as i32;
        let today_input_all: i64 = today_entries
            .iter()
            .map(|e| e.effective_input_tokens + e.cache_read_tokens)
            .sum();
        let today_cache_read_all: i64 = today_entries.iter().map(|e| e.cache_read_tokens).sum();
        let today_cache_hit_rate = if today_input_all > 0 {
            round1(today_cache_read_all as f64 * 100.0 / today_input_all as f64)
        } else {
            0.0
        };
        let savings_ratio = if daily_spent + today_saved > 0.0 {
            round1(today_saved * 100.0 / (daily_spent + today_saved))
        } else {
            0.0
        };

        let mut burn_rate = 0.0;
        if !today_entries.is_empty() && daily_spent > 0.0 {
            if let Some(first_ts) = today_entries
                .iter()
                .map(|e| e.timestamp.with_timezone(&offset))
                .min()
            {
                let active_hours = ((now - first_ts).num_seconds() as f64 / 3600.0).max(0.25);
                burn_rate = round2(daily_spent / active_hours);
            }
        }

        let daily_pct = if quota_cfg.daily_budget_usd > 0.0 {
            Some(round1((daily_spent * 100.0 / quota_cfg.daily_budget_usd).clamp(0.0, 100.0)))
        } else {
            None
        };
        let monthly_pct = if quota_cfg.monthly_budget_usd > 0.0 {
            Some(round1(
                (monthly_spent * 100.0 / quota_cfg.monthly_budget_usd).clamp(0.0, 100.0),
            ))
        } else {
            None
        };

        // 构造待评估席位列表（基础席位 + 多开实例虚拟席位）
        let mut all_seats = doc.seats.clone();
        for inst in &doc.instances {
            if let Some(base) = doc
                .seats
                .iter()
                .find(|s| s.id.eq_ignore_ascii_case(&inst.base_seat_id))
            {
                all_seats.push(inst.to_virtual_seat(base));
            }
        }

        let mut agent_cards: Vec<AgentQuotaCardDto> = Vec::new();
        for seat in &all_seats {
            let raw_seat_today = filter_entries_for_seat_refs(&today_entries, seat);
            let raw_seat_week = filter_entries_for_seat_refs(&week_entries, seat);
            let codex_rl = get_with_codex_alias(rate_limits, &seat.id);
            let rule = get_with_codex_alias(&quota_cfg.seat_rules, &seat.id);
            let snap = proxy_snapshots
                .iter()
                .find(|s| s.seat_id.eq_ignore_ascii_case(&seat.id));
            let tk = takeovers.and_then(|arr| {
                arr.iter()
                    .find(|t| t.seat_id.eq_ignore_ascii_case(&seat.id))
            });

            let latest_entry = raw_seat_today
                .iter()
                .max_by_key(|e| e.timestamp)
                .or_else(|| raw_seat_week.iter().max_by_key(|e| e.timestamp))
                .copied();
            let latest_ctx_tokens = latest_entry
                .map(|e| e.effective_input_tokens + e.cache_read_tokens)
                .unwrap_or(0);

            let reset_since = rule.and_then(|r| r.reset_since);
            let seat_today: Vec<&UsageLogEntry> = match reset_since {
                Some(rs) => raw_seat_today
                    .iter()
                    .copied()
                    .filter(|e| e.timestamp >= rs)
                    .collect(),
                None => raw_seat_today.clone(),
            };
            let seat_week: Vec<&UsageLogEntry> = match reset_since {
                Some(rs) => raw_seat_week
                    .iter()
                    .copied()
                    .filter(|e| e.timestamp >= rs)
                    .collect(),
                None => raw_seat_week.clone(),
            };

            // 仅当席位独立端口已启用或存在在途代理连接时，才算网关内活跃亮绿灯
            let is_running = seat.enabled || snap.is_some_and(|s| s.active_connections > 0);
            let has_activity = is_running
                || tk.is_some_and(|t| t.is_taken_over)
                || !raw_seat_week.is_empty()
                || codex_rl.is_some()
                || rule.is_some();
            if !has_activity || (seat.is_hidden && raw_seat_week.is_empty() && !is_running) {
                continue;
            }

            let s_today_cost = round4(
                seat_today
                    .iter()
                    .filter(|e| e.is_priced)
                    .filter_map(|e| e.cost_usd)
                    .sum(),
            );
            let s_today_tokens: i64 = seat_today.iter().map(|e| e.total_tokens()).sum();
            let s_today_eff_in: i64 = seat_today.iter().map(|e| e.effective_input_tokens).sum();
            let s_today_out: i64 = seat_today.iter().map(|e| e.output_tokens).sum();
            let s_today_cache_read: i64 = seat_today.iter().map(|e| e.cache_read_tokens).sum();
            let s_today_in_all = s_today_eff_in + s_today_cache_read;
            let s_today_cache_hit_rate = if s_today_in_all > 0 {
                round1(s_today_cache_read as f64 * 100.0 / s_today_in_all as f64)
            } else {
                0.0
            };
            let s_today_saved = round4(
                seat_today
                    .iter()
                    .filter(|e| e.is_priced)
                    .map(|e| e.cache_saved_usd)
                    .sum(),
            );
            let show_cost_mode = rule.is_some_and(|r| r.billing_mode.eq_ignore_ascii_case("budget_usd"));

            let mut windows: Vec<QuotaWindowDto> = Vec::new();
            let mut plan_badge: Option<String> = None;
            let mut credits_badge: Option<String> = None;
            let source_kind: String;
            let mut provider_error: Option<String> = None;
            let mut live_fetched_at: Option<DateTime<FixedOffset>> = None;

            let live_snap = live_quotas.and_then(|m| get_with_codex_alias(m, &seat.id));
            if let Some(ls) = live_snap {
                if let Some(ref err) = ls.error {
                    if !err.trim().is_empty() {
                        provider_error = Some(err.clone());
                    }
                }
                live_fetched_at = Some(ls.fetched_at);
            }

            let has_live_windows = live_snap.is_some_and(|ls| !ls.windows.is_empty());
            let has_custom_rule = rule.is_some_and(|r| !r.billing_mode.eq_ignore_ascii_case("auto"));

            if has_live_windows {
                let ls = live_snap.unwrap();
                source_kind = ls.source_kind.clone();
                plan_badge = ls.plan_badge.clone();
                credits_badge = ls.credits_badge.clone();
                windows.extend(ls.windows.clone());
            } else if has_custom_rule {
                let r = rule.unwrap();
                source_kind = "local_estimate".to_string();
                build_windows_from_custom_rule(
                    seat,
                    r,
                    &snapshot,
                    quota_cfg,
                    warn_pct,
                    critical_pct,
                    now,
                    &mut windows,
                );
                plan_badge = match r.billing_mode.as_str() {
                    "subscription_windows" => Some("订阅周期".to_string()),
                    "budget_usd" => Some("预算上限".to_string()),
                    "token_quota" => Some("Token 配额".to_string()),
                    _ => None,
                };
            } else if let Some(crl) = codex_rl {
                source_kind = "native_log".to_string();
                if let Some(ref pt) = crl.plan_type {
                    if !pt.trim().is_empty() {
                        plan_badge = Some(pt.to_ascii_uppercase());
                    }
                }
                if crl.unlimited_credits {
                    credits_badge = Some("Unlimited".to_string());
                } else if crl.has_credits {
                    if let Some(bal) = crl.credits_balance.filter(|&b| b > 0.0) {
                        credits_badge = Some(format!("Credits {}", format_thousands(bal.round() as i64)));
                    }
                }
                if let Some(p_mins) = crl.primary_window_minutes {
                    windows.push(build_native_codex_window(
                        "primary",
                        p_mins,
                        crl.primary_used_percent.unwrap_or(0.0),
                        crl.primary_resets_at,
                        warn_pct,
                        critical_pct,
                        now,
                    ));
                }
                if let Some(s_mins) = crl.secondary_window_minutes {
                    windows.push(build_native_codex_window(
                        "secondary",
                        s_mins,
                        crl.secondary_used_percent.unwrap_or(0.0),
                        crl.secondary_resets_at,
                        warn_pct,
                        critical_pct,
                        now,
                    ));
                }
            } else if seat.id.eq_ignore_ascii_case("claude")
                || seat.id.eq_ignore_ascii_case("agy")
                || seat.id.eq_ignore_ascii_case("antigravity")
            {
                source_kind = "local_estimate".to_string();
                let mut block_cutoff = now - ChronoDuration::hours(5);
                if let Some(rs) = reset_since {
                    if rs > block_cutoff {
                        block_cutoff = rs;
                    }
                }
                let all_refs: Vec<&UsageLogEntry> = snapshot.iter().collect();
                let block_entries: Vec<&UsageLogEntry> = filter_entries_for_seat_refs(&all_refs, seat)
                    .into_iter()
                    .filter(|e| e.timestamp.with_timezone(&offset) >= block_cutoff)
                    .collect();

                let block_tokens: i64 = block_entries.iter().map(|e| e.total_tokens()).sum();
                let resets_at = block_entries
                    .iter()
                    .map(|e| e.timestamp.with_timezone(&offset))
                    .min()
                    .map(|first| first + ChronoDuration::hours(5));

                windows.push(QuotaWindowDto {
                    key: format!("{}-5h", seat.id.to_ascii_lowercase()),
                    label: "5h 用量".to_string(),
                    window_minutes: 300,
                    used_percent: None,
                    used_display: if !block_entries.is_empty() {
                        format!("{} Tokens", format_compact_token_count(block_tokens))
                    } else {
                        "当前空闲".to_string()
                    },
                    sub_display: Some(match resets_at {
                        Some(r) => format!(
                            "{} 次 · 估 {}",
                            block_entries.len(),
                            format_reset_countdown(r, now)
                        ),
                        None => "新对话开启 5h 块".to_string(),
                    }),
                    resets_at,
                    is_native_server_percent: false,
                    tone: "ok".to_string(),
                });

                if !seat_week.is_empty() {
                    let w_tokens: i64 = seat_week.iter().map(|e| e.total_tokens()).sum();
                    windows.push(QuotaWindowDto {
                        key: format!("{}-7d", seat.id.to_ascii_lowercase()),
                        label: "7d 用量".to_string(),
                        window_minutes: 10080,
                        used_percent: None,
                        used_display: format!("{} Tokens", format_compact_token_count(w_tokens)),
                        sub_display: Some(format!("{} 次调用", seat_week.len())),
                        resets_at: None,
                        is_native_server_percent: false,
                        tone: "ok".to_string(),
                    });
                }
            } else {
                source_kind = "local_estimate".to_string();
                let seat_cap = rule
                    .and_then(|r| r.daily_budget_usd)
                    .filter(|&v| v > 0.0)
                    .unwrap_or(0.0);
                let pct = if seat_cap > 0.0 {
                    Some(round1((s_today_cost * 100.0 / seat_cap).clamp(0.0, 100.0)))
                } else {
                    None
                };

                let used_display = if s_today_tokens > 0 {
                    if let Some(p) = pct {
                        format!("${s_today_cost:.2} / ${seat_cap:.0} ({}%)", fmt_pct(p))
                    } else {
                        format!("{} Tokens", format_compact_token_count(s_today_tokens))
                    }
                } else if seat.enabled {
                    "端口监听中 · 待调用".to_string()
                } else {
                    "席位已暂停".to_string()
                };

                let sub_display = if !seat_today.is_empty() {
                    Some(format!("{} 次调用", seat_today.len()))
                } else if !seat_week.is_empty() {
                    Some(format!("近 7 日 {} 次", seat_week.len()))
                } else {
                    None
                };

                windows.push(QuotaWindowDto {
                    key: "daily".to_string(),
                    label: if pct.is_some() {
                        "今日支出".to_string()
                    } else {
                        "今日用量".to_string()
                    },
                    window_minutes: 1440,
                    used_percent: pct,
                    used_display,
                    sub_display,
                    resets_at: Some(today_start + ChronoDuration::days(1)),
                    is_native_server_percent: false,
                    tone: eval_tone(pct, warn_pct, critical_pct).to_string(),
                });

                if seat_week.len() > seat_today.len() {
                    let w_tokens: i64 = seat_week.iter().map(|e| e.total_tokens()).sum();
                    windows.push(QuotaWindowDto {
                        key: "weekly".to_string(),
                        label: "近 7 日用量".to_string(),
                        window_minutes: 10080,
                        used_percent: None,
                        used_display: format!("{} Tokens", format_compact_token_count(w_tokens)),
                        sub_display: Some(format!("{} 次调用", seat_week.len())),
                        resets_at: None,
                        is_native_server_percent: false,
                        tone: "ok".to_string(),
                    });
                }
            }

            let mut highest_tone = "ok".to_string();
            let mut max_pct = 0.0f64;
            for w in &windows {
                if let Some(p) = w.used_percent {
                    if p > max_pct {
                        max_pct = p;
                    }
                }
                if tone_rank(&w.tone) > tone_rank(&highest_tone) {
                    highest_tone = w.tone.clone();
                }
            }

            agent_cards.push(AgentQuotaCardDto {
                seat_id: seat.id.clone(),
                app_name: seat.name.clone(),
                plan_badge,
                credits_badge,
                source_kind,
                provider_error,
                live_fetched_at,
                is_running,
                show_cost_mode,
                today_cost_usd: s_today_cost,
                today_requests: seat_today.len() as i32,
                today_tokens: s_today_tokens,
                today_effective_input_tokens: s_today_eff_in,
                today_output_tokens: s_today_out,
                today_cache_hit_rate: s_today_cache_hit_rate,
                latest_context_tokens: latest_ctx_tokens,
                today_cache_saved_usd: s_today_saved,
                reset_since,
                windows,
                highest_tone,
                max_used_percent: max_pct,
            });
        }

        agent_cards.sort_by(|a, b| {
            tone_rank(&b.highest_tone)
                .cmp(&tone_rank(&a.highest_tone))
                .then_with(|| {
                    b.max_used_percent
                        .partial_cmp(&a.max_used_percent)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| b.is_running.cmp(&a.is_running))
                .then_with(|| b.today_tokens.cmp(&a.today_tokens))
        });

        let traffic_pools =
            SubscriptionTrafficParser::build_traffic_pool_cards(&doc.subscriptions, &doc.nodes, now);

        let mut headline_tone = "ok".to_string();
        let active_live_count = agent_cards.iter().filter(|a| a.is_running).count();
        let mut headline_status = if active_live_count > 0 {
            format!("配额稳态 · {active_live_count} 席活跃")
        } else if !agent_cards.is_empty() {
            format!("配额稳态 · {} 席记录", agent_cards.len())
        } else {
            "配额待命".to_string()
        };

        let daily_tone = eval_tone(daily_pct, warn_pct, critical_pct);
        if tone_rank(daily_tone) > tone_rank(&headline_tone) {
            headline_tone = daily_tone.to_string();
        }

        if let Some(top_alert) = agent_cards.iter().find(|a| a.highest_tone != "ok") {
            let top_win = top_alert
                .windows
                .iter()
                .max_by(|x, y| {
                    x.used_percent
                        .unwrap_or(0.0)
                        .partial_cmp(&y.used_percent.unwrap_or(0.0))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            headline_tone = top_alert.highest_tone.clone();
            headline_status = match top_win.and_then(|w| w.used_percent.map(|p| (w, p))) {
                Some((w, p)) => format!("{} {} {}%", top_alert.app_name, w.label, fmt_pct(p)),
                None => format!("{} 接近配额阈值", top_alert.app_name),
            };
        } else if let Some(dp) = daily_pct.filter(|&p| p >= warn_pct as f64) {
            headline_status = format!("今日预算已用 {}%", fmt_pct(dp));
        } else if let Some(low_pool) = traffic_pools.iter().find(|t| t.tone == "critical") {
            headline_tone = "critical".to_string();
            headline_status = format!("{} 流量/期限告急", low_pool.name);
        }

        QuotaOverviewDto {
            daily_spent_usd: daily_spent,
            daily_budget_usd: quota_cfg.daily_budget_usd,
            daily_used_percent: daily_pct,
            monthly_spent_usd: monthly_spent,
            monthly_budget_usd: quota_cfg.monthly_budget_usd,
            monthly_used_percent: monthly_pct,
            burn_rate_usd_per_hour: burn_rate,
            today_cache_saved_usd: today_saved,
            cache_savings_ratio_percent: savings_ratio,
            today_total_tokens,
            week_total_tokens,
            today_total_requests,
            week_total_requests,
            today_cache_hit_rate,
            warn_percent: warn_pct,
            critical_percent: critical_pct,
            headline_status,
            headline_tone,
            active_agents: agent_cards,
            traffic_pools,
        }
    }

    /// 按排序模式排列席位列表（frequency 智能高频优先 vs manual 手动拖拽顺序）
    pub fn order_seats(
        &self,
        seats: &[AppSeat],
        sort_mode: Option<&str>,
        traffic_snapshots: Option<&[SeatTrafficSnapshot]>,
        seat_takeovers: Option<&[SeatTakeoverStatus]>,
        now_override: Option<DateTime<FixedOffset>>,
        entries_override: Option<&[UsageLogEntry]>,
    ) -> Vec<AppSeat> {
        if seats.len() <= 1 {
            return seats.to_vec();
        }

        if sort_mode.is_some_and(|m| m.eq_ignore_ascii_case("manual")) {
            let mut indexed: Vec<(usize, &AppSeat)> = seats.iter().enumerate().collect();
            indexed.sort_by(|(ia, a), (ib, b)| {
                let pa = if a.is_pinned { 0 } else { 1 };
                let pb = if b.is_pinned { 0 } else { 1 };
                pa.cmp(&pb)
                    .then_with(|| a.sort_order.cmp(&b.sort_order))
                    .then_with(|| ia.cmp(ib))
            });
            return indexed.into_iter().map(|(_, s)| s.clone()).collect();
        }

        let snapshot: Vec<UsageLogEntry> = match entries_override {
            Some(ov) => ov.to_vec(),
            None => self
                .state
                .lock()
                .map(|st| st.entries.clone())
                .unwrap_or_default(),
        };

        let now = now_override.unwrap_or_else(|| Local::now().fixed_offset());
        let offset = *now.offset();
        let today_start = start_of_day(now);
        let week_cutoff = now - ChronoDuration::days(7);
        let month_cutoff = now - ChronoDuration::days(30);

        let recent_month: Vec<&UsageLogEntry> = snapshot
            .iter()
            .filter(|e| e.timestamp.with_timezone(&offset) >= month_cutoff)
            .collect();

        let mut traffic_by_seat: HashMap<String, &SeatTrafficSnapshot> = HashMap::new();
        if let Some(ts) = traffic_snapshots {
            for t in ts {
                traffic_by_seat
                    .entry(t.seat_id.to_ascii_lowercase())
                    .or_insert(t);
            }
        }
        let mut takeover_by_seat: HashMap<String, &SeatTakeoverStatus> = HashMap::new();
        if let Some(tks) = seat_takeovers {
            for t in tks {
                takeover_by_seat
                    .entry(t.seat_id.to_ascii_lowercase())
                    .or_insert(t);
            }
        }

        let mut scored: Vec<(usize, i64, &AppSeat)> = seats
            .iter()
            .enumerate()
            .map(|(index, seat)| {
                let matched = filter_entries_for_seat_refs(&recent_month, seat);
                let mut today_count = 0i64;
                let mut week_count = 0i64;
                for m in &matched {
                    let ts = m.timestamp.with_timezone(&offset);
                    if ts >= today_start {
                        today_count += 1;
                    }
                    if ts >= week_cutoff {
                        week_count += 1;
                    }
                }

                let mut score = today_count * 10 + week_count * 3 + matched.len() as i64;
                let key = seat.id.to_ascii_lowercase();
                if let Some(snap) = traffic_by_seat.get(&key) {
                    score += snap.total_connections * 5;
                    if snap.active_connections > 0 {
                        score += 40;
                    }
                    if snap.bytes_tx + snap.bytes_rx > 0 {
                        score += 30;
                    }
                }
                if seat.enabled {
                    score += 120;
                }
                if let Some(tk) = takeover_by_seat.get(&key) {
                    if tk.is_taken_over {
                        score += 80;
                    }
                    if tk.is_process_running {
                        score += 60;
                    }
                }
                (index, score, seat)
            })
            .collect();

        scored.sort_by(|(ia, sa, a), (ib, sb, b)| {
            let pa = if a.is_pinned { 0 } else { 1 };
            let pb = if b.is_pinned { 0 } else { 1 };
            pa.cmp(&pb)
                .then_with(|| sb.cmp(sa))
                .then_with(|| a.sort_order.cmp(&b.sort_order))
                .then_with(|| ia.cmp(ib))
        });

        scored.into_iter().map(|(_, _, s)| s.clone()).collect()
    }
}

// ==================== 内部聚合与格式化工具函数 ====================

fn build_timeline(
    range: &str,
    entries: &[UsageLogEntry],
    now: DateTime<FixedOffset>,
) -> Vec<UsageBucketPoint> {
    let offset = *now.offset();
    let mut points = Vec::new();

    if range == "today" {
        let max_hour = now.hour();
        let mut by_hour: HashMap<u32, Vec<&UsageLogEntry>> = HashMap::new();
        for e in entries {
            let h = e.timestamp.with_timezone(&offset).hour();
            by_hour.entry(h).or_default().push(e);
        }
        for h in 0..=max_hour {
            points.push(create_bucket(
                format!("{h:02}:00"),
                by_hour.get(&h).map(|v| v.as_slice()),
            ));
        }
        return points;
    }

    if range == "24h" {
        let cur_hour = offset
            .with_ymd_and_hms(now.year(), now.month(), now.day(), now.hour(), 0, 0)
            .single()
            .unwrap_or(now);
        let start_hour = cur_hour - ChronoDuration::hours(23);
        let mut by_key: HashMap<(NaiveDate, u32), Vec<&UsageLogEntry>> = HashMap::new();
        for e in entries {
            let lt = e.timestamp.with_timezone(&offset);
            by_key
                .entry((lt.date_naive(), lt.hour()))
                .or_default()
                .push(e);
        }
        for i in 0..24 {
            let slot = start_hour + ChronoDuration::hours(i);
            let k = (slot.date_naive(), slot.hour());
            points.push(create_bucket(
                format!("{:02}:00", slot.hour()),
                by_key.get(&k).map(|v| v.as_slice()),
            ));
        }
        return points;
    }

    let mut days = if range == "7d" { 7i64 } else { 30i64 };
    let today_date = now.date_naive();
    let mut by_day: HashMap<NaiveDate, Vec<&UsageLogEntry>> = HashMap::new();
    for e in entries {
        let d = e.timestamp.with_timezone(&offset).date_naive();
        by_day.entry(d).or_default().push(e);
    }

    if range == "all" && !entries.is_empty() {
        if let Some(min_date) = by_day.keys().min().copied() {
            days = ((today_date - min_date).num_days() + 1).clamp(7, 60);
        }
    }

    for i in (0..days).rev() {
        let d = today_date - ChronoDuration::days(i);
        points.push(create_bucket(
            format!("{:02}-{:02}", d.month(), d.day()),
            by_day.get(&d).map(|v| v.as_slice()),
        ));
    }
    points
}

fn create_bucket(label: String, list: Option<&[&UsageLogEntry]>) -> UsageBucketPoint {
    let Some(items) = list.filter(|l| !l.is_empty()) else {
        return UsageBucketPoint {
            label,
            ..UsageBucketPoint::default()
        };
    };
    let eff_in: i64 = items.iter().map(|x| x.effective_input_tokens).sum();
    let out_tok: i64 = items.iter().map(|x| x.output_tokens).sum();
    let cr: i64 = items.iter().map(|x| x.cache_read_tokens).sum();
    let cw: i64 = items.iter().map(|x| x.cache_write_tokens).sum();
    let prompt = eff_in + cw + cr;
    UsageBucketPoint {
        label,
        requests: items.len() as i32,
        total_tokens: eff_in + out_tok + cr + cw,
        effective_input_tokens: eff_in,
        output_tokens: out_tok,
        cache_read_tokens: cr,
        cache_hit_rate: if prompt > 0 {
            round1(cr as f64 * 100.0 / prompt as f64)
        } else {
            0.0
        },
        cost_usd: round4(
            items
                .iter()
                .filter(|x| x.is_priced)
                .filter_map(|x| x.cost_usd)
                .sum(),
        ),
    }
}

fn build_year_heatmap(
    entries: &[&UsageLogEntry],
    today_date: NaiveDate,
    offset: FixedOffset,
) -> (Vec<DailyHeatmapCell>, i32) {
    let start_date = today_date - ChronoDuration::days(364);
    let mut by_day: HashMap<NaiveDate, (i32, i64, f64)> = HashMap::new();
    for e in entries {
        let d = e.timestamp.with_timezone(&offset).date_naive();
        let stat = by_day.entry(d).or_insert((0, 0, 0.0));
        stat.0 += 1;
        stat.1 += e.total_tokens();
        if e.is_priced {
            if let Some(c) = e.cost_usd {
                stat.2 += c;
            }
        }
    }

    let mut positives: Vec<i64> = by_day
        .iter()
        .filter(|(d, s)| **d >= start_date && **d <= today_date && s.1 > 0)
        .map(|(_, s)| s.1)
        .collect();
    positives.sort_unstable();

    let q1 = if !positives.is_empty() {
        positives[(positives.len() as f64 * 0.25) as usize]
    } else {
        1
    };
    let q2 = if !positives.is_empty() {
        positives[(positives.len() as f64 * 0.50) as usize]
    } else {
        2
    };
    let q3 = if !positives.is_empty() {
        positives[(positives.len() as f64 * 0.75) as usize]
    } else {
        3
    };

    let mut cells = Vec::with_capacity(365);
    let mut active_days = 0i32;

    for i in 0..365 {
        let d = start_date + ChronoDuration::days(i);
        let date_str = d.format("%Y-%m-%d").to_string();
        if let Some(&(reqs, tokens, cost)) = by_day.get(&d).filter(|s| s.0 > 0) {
            active_days += 1;
            let level = if tokens <= 0 || tokens <= q1 {
                1
            } else if tokens <= q2 {
                2
            } else if tokens <= q3 {
                3
            } else {
                4
            };
            cells.push(DailyHeatmapCell {
                date: date_str,
                requests: reqs,
                total_tokens: tokens,
                cost_usd: round4(cost),
                level,
            });
        } else {
            cells.push(DailyHeatmapCell {
                date: date_str,
                requests: 0,
                total_tokens: 0,
                cost_usd: 0.0,
                level: 0,
            });
        }
    }

    (cells, active_days)
}

fn merge_app_and_proxy_summaries(
    entries: &[UsageLogEntry],
    proxy_snapshots: &[SeatTrafficSnapshot],
) -> Vec<AppUsageAndProxySummary> {
    let mut usage_by_app: HashMap<String, (String, Vec<&UsageLogEntry>)> = HashMap::new();
    for e in entries {
        usage_by_app
            .entry(e.app_name.to_ascii_lowercase())
            .or_insert_with(|| (e.app_name.clone(), Vec::new()))
            .1
            .push(e);
    }

    let mut grouped: Vec<(String, Vec<&UsageLogEntry>)> = usage_by_app.into_values().collect();
    grouped.sort_by(|a, b| {
        let ta: i64 = a.1.iter().map(|x| x.total_tokens()).sum();
        let tb: i64 = b.1.iter().map(|x| x.total_tokens()).sum();
        tb.cmp(&ta)
    });

    let map_usage_key_to_seat_id = |app_name: &str| -> String {
        match app_name.to_ascii_lowercase().as_str() {
            "claude code" | "claude" => "claude".to_string(),
            "codex" | "chatgpt" => "chatgpt".to_string(),
            "antigravity" => "agy".to_string(),
            "cursor" => "cursor".to_string(),
            other => other.to_string(),
        }
    };

    let mut result = Vec::new();
    let mut matched_seats: HashSet<String> = HashSet::new();

    for (app_name, list) in grouped {
        let seat_id = map_usage_key_to_seat_id(&app_name);
        let seat = proxy_snapshots
            .iter()
            .find(|s| s.seat_id.eq_ignore_ascii_case(&seat_id));
        if let Some(s) = seat {
            matched_seats.insert(s.seat_id.to_ascii_lowercase());
        }

        let eff_in: i64 = list.iter().map(|x| x.effective_input_tokens).sum();
        let cr: i64 = list.iter().map(|x| x.cache_read_tokens).sum();
        let cw: i64 = list.iter().map(|x| x.cache_write_tokens).sum();
        let prompt = eff_in + cr + cw;

        result.push(AppUsageAndProxySummary {
            app_name,
            requests: list.len() as i32,
            total_tokens: list.iter().map(|x| x.total_tokens()).sum(),
            cache_hit_rate: if prompt > 0 {
                round1(cr as f64 * 100.0 / prompt as f64)
            } else {
                0.0
            },
            cost_usd: round4(
                list.iter()
                    .filter(|x| x.is_priced)
                    .filter_map(|x| x.cost_usd)
                    .sum(),
            ),
            seat_port: Some(match seat {
                Some(s) => format!("127.0.0.1:{}", s.local_port),
                None => "直连本地日志".to_string(),
            }),
            bound_node_name: Some(
                seat.map(|s| s.bound_node_name.clone())
                    .unwrap_or_else(|| "—".to_string()),
            ),
            exit_ip: Some(
                seat.map(|s| s.exit_ip.clone())
                    .unwrap_or_else(|| "—".to_string()),
            ),
            proxy_connections: seat.map(|s| s.total_connections).unwrap_or(0),
            bytes_tx: seat.map(|s| s.bytes_tx).unwrap_or(0),
            bytes_rx: seat.map(|s| s.bytes_rx).unwrap_or(0),
        });
    }

    for seat in proxy_snapshots {
        if !matched_seats.contains(&seat.seat_id.to_ascii_lowercase()) {
            result.push(AppUsageAndProxySummary {
                app_name: seat.app_name.clone(),
                requests: 0,
                total_tokens: 0,
                cache_hit_rate: 0.0,
                cost_usd: 0.0,
                seat_port: Some(format!("127.0.0.1:{}", seat.local_port)),
                bound_node_name: Some(seat.bound_node_name.clone()),
                exit_ip: Some(seat.exit_ip.clone()),
                proxy_connections: seat.total_connections,
                bytes_tx: seat.bytes_tx,
                bytes_rx: seat.bytes_rx,
            });
        }
    }

    result
}

fn get_with_codex_alias<'a, T>(map: &'a HashMap<String, T>, seat_id: &str) -> Option<&'a T> {
    let find_ci = |target: &str| -> Option<&'a T> {
        map.get(target).or_else(|| {
            map.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(target))
                .map(|(_, v)| v)
        })
    };

    if let Some(v) = find_ci(seat_id) {
        return Some(v);
    }
    if seat_id.eq_ignore_ascii_case("chatgpt") {
        return find_ci("codex");
    }
    if seat_id.eq_ignore_ascii_case("codex") {
        return find_ci("chatgpt");
    }
    let lower = seat_id.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("chatgpt:inst:") {
        return find_ci(&format!("codex:inst:{rest}"));
    }
    if let Some(rest) = lower.strip_prefix("codex:inst:") {
        return find_ci(&format!("chatgpt:inst:{rest}"));
    }
    None
}

fn filter_entries_for_seat_refs<'a>(
    entries: &[&'a UsageLogEntry],
    seat: &AppSeat,
) -> Vec<&'a UsageLogEntry> {
    if seat.is_instance() {
        return entries
            .iter()
            .copied()
            .filter(|e| e.app_name.eq_ignore_ascii_case(&seat.id))
            .collect();
    }
    let id = seat.id.to_ascii_lowercase();
    entries
        .iter()
        .copied()
        .filter(|e| {
            let app = e.app_name.to_ascii_lowercase();
            match id.as_str() {
                "claude" => app == "claude code" || app == "claude",
                "chatgpt" | "codex" => app == "codex" || app == "chatgpt",
                "agy" | "antigravity" => app == "antigravity" || app == "agy",
                _ => app == id || e.app_name.eq_ignore_ascii_case(&seat.name),
            }
        })
        .collect()
}

fn build_native_codex_window(
    key: &str,
    window_minutes: i32,
    used_percent: f64,
    resets_at: Option<DateTime<FixedOffset>>,
    warn_pct: i32,
    critical_pct: i32,
    now: DateTime<FixedOffset>,
) -> QuotaWindowDto {
    let expired = resets_at.is_some_and(|r| r <= now);
    let effective_pct = if expired {
        0.0
    } else {
        round1(used_percent).clamp(0.0, 100.0)
    };
    let sub_text = match resets_at {
        Some(_) if expired => "新周期已重置".to_string(),
        Some(r) => format_reset_countdown(r, now),
        None => "原生配额窗口".to_string(),
    };
    QuotaWindowDto {
        key: key.to_string(),
        label: format_window_label(window_minutes),
        window_minutes,
        used_percent: Some(effective_pct),
        used_display: format!("{}%", fmt_pct(effective_pct)),
        sub_display: Some(sub_text),
        resets_at,
        is_native_server_percent: true,
        tone: eval_tone(Some(effective_pct), warn_pct, critical_pct).to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_windows_from_custom_rule(
    seat: &AppSeat,
    rule: &SeatQuotaRule,
    all_entries: &[UsageLogEntry],
    global_cfg: &QuotaBudgetSettings,
    warn_pct: i32,
    critical_pct: i32,
    now: DateTime<FixedOffset>,
    output: &mut Vec<QuotaWindowDto>,
) {
    let offset = *now.offset();
    let all_refs: Vec<&UsageLogEntry> = all_entries.iter().collect();

    let mut add_bucket = |key: &str, window_mins: i32, limit_val: Option<f64>| {
        let mut start: DateTime<FixedOffset>;
        let mut reset_at: Option<DateTime<FixedOffset>>;
        let mut label = format_window_label(window_mins);

        if window_mins == 1440 {
            start = start_of_day(now);
            reset_at = Some(start + ChronoDuration::days(1));
        } else if window_mins == 43200 {
            start = start_of_month(now);
            reset_at = Some(start_of_next_month(now));
        } else if window_mins == 10080 {
            if let Some(target_dow) = rule.weekly_reset_day_of_week.filter(|&d| (0..=6).contains(&d))
            {
                let target_hour = rule.weekly_reset_hour.unwrap_or(0).clamp(0, 23) as u32;
                let cur_dow = now.weekday().num_days_from_sunday() as i32;
                let days_back = ((cur_dow - target_dow) + 7) % 7;
                let base_today = offset
                    .with_ymd_and_hms(now.year(), now.month(), now.day(), target_hour, 0, 0)
                    .single()
                    .unwrap_or(now);
                let mut candidate = base_today - ChronoDuration::days(i64::from(days_back));
                if candidate > now {
                    candidate -= ChronoDuration::days(7);
                }
                start = candidate;
                reset_at = Some(candidate + ChronoDuration::days(7));
            } else {
                start = now - ChronoDuration::days(7);
                reset_at = None;
                label = "近 7 日累计".to_string();
            }
        } else {
            start = now - ChronoDuration::minutes(i64::from(window_mins));
            reset_at = None;
        }

        if let Some(rs) = rule.reset_since {
            if rs > start {
                start = rs;
            }
        }

        let list: Vec<&UsageLogEntry> = filter_entries_for_seat_refs(&all_refs, seat)
            .into_iter()
            .filter(|e| e.timestamp.with_timezone(&offset) >= start)
            .collect();

        let cost = round4(
            list.iter()
                .filter(|x| x.is_priced)
                .filter_map(|x| x.cost_usd)
                .sum(),
        );
        let tokens: i64 = list.iter().map(|x| x.total_tokens()).sum();

        if window_mins != 1440 && window_mins != 43200 && window_mins != 10080 && !list.is_empty() {
            if let Some(first) = list
                .iter()
                .map(|x| x.timestamp.with_timezone(&offset))
                .min()
            {
                reset_at = Some(first + ChronoDuration::minutes(i64::from(window_mins)));
            }
        }

        let mut pct: Option<f64> = None;
        let display: String;
        if rule.billing_mode == "token_quota" && limit_val.is_some_and(|v| v > 0.0) {
            let lv = limit_val.unwrap();
            let cap_tokens = lv * 1_000_000.0;
            let p = round1((tokens as f64 * 100.0 / cap_tokens).clamp(0.0, 100.0));
            pct = Some(p);
            display = format!(
                "{} / {}M ({}%)",
                format_compact_token_count(tokens),
                fmt_pct(lv),
                fmt_pct(p)
            );
        } else if limit_val.is_some_and(|v| v > 0.0) {
            let lv = limit_val.unwrap();
            let p = round1((cost * 100.0 / lv).clamp(0.0, 100.0));
            pct = Some(p);
            display = format!("${cost:.2} / ${} ({}%)", fmt_money_cap(lv), fmt_pct(p));
        } else {
            display = format!("{} Tokens", format_compact_token_count(tokens));
        }

        let sub_display = if window_mins == 10080 && reset_at.is_none() {
            if !list.is_empty() {
                format!("{} 次调用", list.len())
            } else {
                "暂无调用".to_string()
            }
        } else if let Some(r) = reset_at {
            let is_exact_anchor = matches!(window_mins, 1440 | 43200 | 10080);
            if !list.is_empty() || is_exact_anchor {
                if is_exact_anchor {
                    format!("{} 次 · {}", list.len(), format_reset_countdown(r, now))
                } else {
                    format!("{} 次 · 估 {}", list.len(), format_reset_countdown(r, now))
                }
            } else {
                "暂无消耗".to_string()
            }
        } else {
            "暂无消耗".to_string()
        };

        output.push(QuotaWindowDto {
            key: key.to_string(),
            label,
            window_minutes: window_mins,
            used_percent: pct,
            used_display: display,
            sub_display: Some(sub_display),
            resets_at: reset_at,
            is_native_server_percent: false,
            tone: eval_tone(pct, warn_pct, critical_pct).to_string(),
        });
    };

    let p_mins = rule
        .primary_window_minutes
        .filter(|&v| v > 0)
        .unwrap_or_else(|| if rule.billing_mode == "budget_usd" { 1440 } else { 300 });
    let p_lim = rule.primary_limit.or(rule.daily_budget_usd).or_else(|| {
        if rule.billing_mode == "budget_usd" && global_cfg.daily_budget_usd > 0.0 {
            Some(global_cfg.daily_budget_usd)
        } else {
            None
        }
    });
    add_bucket("primary", p_mins, p_lim);

    if let Some(s_mins) = rule.secondary_window_minutes.filter(|&v| v > 0) {
        add_bucket("secondary", s_mins, rule.secondary_limit);
    }
}

pub fn format_window_label(window_minutes: i32) -> String {
    match window_minutes {
        m if m <= 60 => format!("{}m 窗口", m.max(1)),
        300 => "5h 窗口".to_string(),
        1440 => "日额度".to_string(),
        10080 => "周额度".to_string(),
        40320..=44640 => "月额度".to_string(),
        m if m < 1440 && m % 60 == 0 => format!("{}h 窗口", m / 60),
        m if m >= 1440 && m % 1440 == 0 => format!("{}d 额度", m / 1440),
        m => format!("{m}m 窗口"),
    }
}

fn format_reset_countdown(resets_at: DateTime<FixedOffset>, now: DateTime<FixedOffset>) -> String {
    let secs = (resets_at - now).num_seconds();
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

fn eval_tone(pct: Option<f64>, warn_pct: i32, critical_pct: i32) -> &'static str {
    let Some(p) = pct else {
        return "ok";
    };
    if p >= critical_pct as f64 {
        "critical"
    } else if p >= warn_pct as f64 {
        "warn"
    } else {
        "ok"
    }
}

fn tone_rank(tone: &str) -> i32 {
    match tone {
        "critical" => 2,
        "warn" => 1,
        _ => 0,
    }
}

fn format_compact_token_count(tokens: i64) -> String {
    if tokens >= 1_000_000 {
        let v = (tokens as f64 / 1_000_000.0 * 100.0).round() / 100.0;
        format!("{}M", trim_trailing_zeros(format!("{v:.2}")))
    } else if tokens >= 1_000 {
        let v = (tokens as f64 / 1_000.0 * 10.0).round() / 10.0;
        format!("{}K", trim_trailing_zeros(format!("{v:.1}")))
    } else {
        tokens.to_string()
    }
}

fn trim_trailing_zeros(mut s: String) -> String {
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}

fn start_of_day(now: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
    now.offset()
        .with_ymd_and_hms(now.year(), now.month(), now.day(), 0, 0, 0)
        .single()
        .unwrap_or(now)
}

fn start_of_month(now: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
    now.offset()
        .with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(now)
}

fn start_of_next_month(now: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
    let (y, m) = if now.month() == 12 {
        (now.year() + 1, 1)
    } else {
        (now.year(), now.month() + 1)
    };
    now.offset()
        .with_ymd_and_hms(y, m, 1, 0, 0, 0)
        .single()
        .unwrap_or(now + ChronoDuration::days(30))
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

fn fmt_pct(v: f64) -> String {
    let r = round1(v);
    if (r - r.round()).abs() < 1e-9 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r:.1}")
    }
}

fn fmt_money_cap(v: f64) -> String {
    let r = round2(v);
    trim_trailing_zeros(format!("{r:.2}"))
}
