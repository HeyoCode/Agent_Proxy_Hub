//! 核心运行时协调器（HubCoordinator）：
//! 编排存储、物理网卡隔离、DNS、sing-box Sidecar、混合代理、健康巡检、纯净度评估、
//! 应用接管、多开实例、遥测统计、配额客户端、WebDAV 同步、维护与后台守护任务。

use aph_apps::{
    decode_jwt_email_unverified, read_local_antigravity_credential, AppInstanceManager,
    AppProxyTakeoverService,
};
use aph_core::{
    AccountPoolSummaryDto, AccountPublicDto, AppSeat, AppUpdateService, HubEventLogger,
    HubStateDocument, HubStateStore, LiveQuotaSnapshot, PlatformPoolSummaryDto, ProjectMetadata,
    ProxyProtocol, SeatTrafficSnapshot, StorageMaintenanceService, SubscriptionSource,
};
use aph_net::{
    CleanDnsResolver, MixedProxyServer, NodeHealthChecker, NodePurityAnalyzer, PhysicalNicManager,
    ProxyNodeImporter, SingBoxSidecarManager, SubscriptionSyncEngine, SubscriptionTrafficParser,
    SyncDiffResult, UpstreamConnector,
};
use aph_telemetry::{
    ClaudeOAuthQuotaClient, ExternalQuotaProviderService, ModelPricingCatalog,
    MultiPlatformQuotaClient, SessionLogScanner, UsageStatsService,
};
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

/// Host 运行配置（支持测试环境隔离目录与验证预览端口模式）
#[derive(Debug, Clone, Default)]
pub struct HubHostOptions {
    pub custom_hub_dir: Option<PathBuf>,
    pub custom_user_home: Option<PathBuf>,
    pub custom_wwwroot: Option<PathBuf>,
    pub verify_port: Option<u16>,
    pub override_bind_port: Option<u16>,
    #[doc(hidden)]
    pub allow_loopback_subscription: bool,
}

struct WsOverviewCache {
    rev: i64,
    cached_at: Instant,
    bytes: String,
}

/// 一次性 OAuth 2.0 环回授权会话状态
#[derive(Debug, Clone)]
pub struct OAuthSessionRecord {
    pub session_id: String,
    pub platform: String,
    pub state_token: String,
    pub oauth_client_id: String,
    pub redirect_uri: String,
    pub auth_url: String,
    pub code_verifier: Option<String>,
    pub user_code: Option<String>,
    pub verification_url: Option<String>,
    pub device_auth_id: Option<String>,
    pub bound_node_id: Option<String>,
    pub label: Option<String>,
    /// "pending" | "exchanging" | "completed" | "cancelled" | "error"
    pub status: String,
    pub message: Option<String>,
    pub account: Option<AccountPublicDto>,
    pub cancel_token: CancellationToken,
    pub created_at: Instant,
}

/// 跨平台核心运行时控制器
pub struct HubCoordinator {
    pub is_verify_only: bool,
    pub api_token: String,
    pub allow_loopback_subscription: bool,
    pub custom_user_home: Option<PathBuf>,
    pub store: Arc<HubStateStore>,
    pub doc: Mutex<HubStateDocument>,
    pub nic_manager: Arc<PhysicalNicManager>,
    pub dns_resolver: Arc<CleanDnsResolver>,
    pub sidecar: Arc<SingBoxSidecarManager>,
    pub connector: Arc<UpstreamConnector>,
    pub proxy_server: Arc<MixedProxyServer>,
    pub health_checker: Arc<NodeHealthChecker>,
    pub pricing_catalog: Arc<ModelPricingCatalog>,
    pub usage_service: Arc<UsageStatsService>,
    pub external_quota_provider: Arc<ExternalQuotaProviderService>,
    pub claude_oauth_client: Arc<ClaudeOAuthQuotaClient>,
    pub multi_platform_quota_client: Arc<MultiPlatformQuotaClient>,
    pub takeover_service: Arc<AppProxyTakeoverService>,
    pub instance_manager: Arc<AppInstanceManager>,
    pub maintenance_service: Arc<StorageMaintenanceService>,
    pub update_service: Arc<AppUpdateService>,
    pub state_revision: AtomicI64,
    pub manual_verify_running: AtomicI32,
    pub sub_refresh_gate: Semaphore,
    pub switch_lock: tokio::sync::Mutex<()>,
    pub webdav_lock: tokio::sync::Mutex<()>,
    account_refresh_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    pub oauth_sessions: Mutex<HashMap<String, OAuthSessionRecord>>,
    pub oauth_endpoint_override: Mutex<Option<(String, String)>>,
    pub cloudcode_endpoint_override: Mutex<Option<String>>,
    pub shutdown_token: CancellationToken,
    ws_cache: Mutex<Option<WsOverviewCache>>,
    local_cred_cache: Mutex<Option<(Instant, Option<String>, Option<String>)>>,
    multi_cred_cache: Mutex<HashMap<String, (Instant, Option<aph_apps::LocalPlatformCredential>)>>,
}

impl HubCoordinator {
    pub fn new(opts: &HubHostOptions) -> Result<Arc<Self>, String> {
        if let Some(ref custom_dir) = opts.custom_hub_dir {
            HubEventLogger::default_logger().redirect_log_dir(custom_dir.join("logs"));
        }
        let store = Arc::new(
            HubStateStore::new(opts.custom_hub_dir.as_deref())
                .map_err(|e| format!("初始化状态存储失败: {e}"))?,
        );
        let api_token = aph_core::generate_random_hex_token(32);
        let runtime_dir = store.hub_dir().join("runtime");
        let token_path = runtime_dir.join("api.token");
        let token_tmp = runtime_dir.join(format!(
            "api.token.{}.tmp",
            aph_core::new_short_hex(6)
        ));
        if let Err(err) =
            aph_core::write_private_bytes_atomic(&token_tmp, &token_path, api_token.as_bytes())
        {
            HubEventLogger::default_logger().warn(
                "SECURITY",
                format!("写入会话令牌文件 runtime/api.token 失败（内存令牌仍生效）：{err}"),
            );
        }
        let mut doc = store
            .load_or_create_default()
            .map_err(|e| format!("加载状态文档失败: {e}"))?;
        let merged_dups = crate::accounts_api::deduplicate_accounts_locked(&mut doc.accounts);
        if merged_dups > 0 {
            let _ = store.save(&doc);
            HubEventLogger::default_logger().info(
                "ACCOUNT",
                format!("启动自愈：已自动合并 {merged_dups} 条历史重复分裂账号记录（保留健康主号与节点绑定）"),
            );
        }

        let nic_manager = Arc::new(PhysicalNicManager::new(
            doc.isolation.locked_physical_nic_id.as_deref(),
        ));
        let dns_resolver = Arc::new(CleanDnsResolver::new(Arc::clone(&nic_manager)));
        let sidecar = Arc::new(SingBoxSidecarManager::new(opts.custom_hub_dir.as_deref()));
        sidecar.set_custom_binary_path(doc.isolation.custom_sing_box_path.as_deref());
        let connector = Arc::new(UpstreamConnector::new(
            Arc::clone(&nic_manager),
            Arc::clone(&dns_resolver),
            Some(Arc::clone(&sidecar)),
        ));
        let proxy_server = MixedProxyServer::new(Arc::clone(&connector));
        let health_checker = Arc::new(NodeHealthChecker::new(Arc::clone(&connector)));

        let pricing_catalog = Arc::new(ModelPricingCatalog::new());
        pricing_catalog.set_custom_rules(&doc.custom_pricings);
        let scanner = Arc::new(SessionLogScanner::new(opts.custom_user_home.clone()));
        let usage_service = Arc::new(UsageStatsService::new(
            Arc::clone(&scanner),
            Arc::clone(&pricing_catalog),
        ));

        let takeover_service = Arc::new(AppProxyTakeoverService::new(
            opts.custom_user_home.as_deref(),
            None,
            opts.custom_hub_dir.as_deref(),
            None,
            None,
        ));
        let instance_manager = Arc::new(AppInstanceManager::new(
            Arc::clone(&store),
            Arc::clone(&takeover_service),
        ));
        let maintenance_service = Arc::new(match opts.custom_hub_dir {
            Some(ref d) => StorageMaintenanceService::from_hub_dir(d.clone()),
            None => StorageMaintenanceService::new(opts.custom_user_home.as_deref()),
        });
        let update_service = Arc::new(AppUpdateService::new());

        let is_verify_only = opts.verify_port.is_some();

        if !is_verify_only {
            let eff_seats = build_effective_seats(&doc);
            proxy_server.update_topology(&eff_seats, &doc.nodes, &doc.isolation);
        }

        let enabled_cnt = doc.seats.iter().filter(|s| s.enabled).count();
        let total_cnt = doc.seats.len();
        let nic_name = nic_manager
            .get_locked_adapter()
            .map(|a| a.name)
            .unwrap_or_else(|| "未锁定".to_string());
        HubEventLogger::default_logger().info(
            "SYSTEM",
            format!(
                "Agent Proxy Hub v{} 核心初始化完成（VerifyOnly={is_verify_only} · 网卡={nic_name} · 启用席位={enabled_cnt}/{total_cnt}）",
                ProjectMetadata::VERSION
            ),
        );

        let coord = Arc::new(Self {
            is_verify_only,
            api_token,
            allow_loopback_subscription: opts.allow_loopback_subscription,
            custom_user_home: opts.custom_user_home.clone(),
            store,
            doc: Mutex::new(doc),
            nic_manager,
            dns_resolver,
            sidecar,
            connector,
            proxy_server,
            health_checker,
            pricing_catalog,
            usage_service,
            external_quota_provider: Arc::new(ExternalQuotaProviderService::new()),
            claude_oauth_client: Arc::new(ClaudeOAuthQuotaClient::new()),
            multi_platform_quota_client: Arc::new(MultiPlatformQuotaClient::new()),
            takeover_service,
            instance_manager,
            maintenance_service,
            update_service,
            state_revision: AtomicI64::new(0),
            manual_verify_running: AtomicI32::new(0),
            sub_refresh_gate: Semaphore::new(1),
            switch_lock: tokio::sync::Mutex::new(()),
            webdav_lock: tokio::sync::Mutex::new(()),
            account_refresh_locks: Mutex::new(HashMap::new()),
            oauth_sessions: Mutex::new(HashMap::new()),
            oauth_endpoint_override: Mutex::new(None),
            cloudcode_endpoint_override: Mutex::new(None),
            shutdown_token: CancellationToken::new(),
            ws_cache: Mutex::new(None),
            local_cred_cache: Mutex::new(None),
            multi_cred_cache: Mutex::new(HashMap::new()),
        });

        Ok(coord)
    }

    pub fn bump_revision(&self) {
        self.state_revision.fetch_add(1, Ordering::SeqCst);
    }

    pub fn current_revision(&self) -> i64 {
        self.state_revision.load(Ordering::SeqCst)
    }

    /// 获取单账号异步刷新互斥锁，防止后台定时巡检、手动检活与切号前续期并发触发 RT 轮换撞车
    pub fn account_refresh_lock(&self, account_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self
            .account_refresh_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if map.len() > 256 {
            map.retain(|_, v| Arc::strong_count(v) > 1);
        }
        Arc::clone(
            map.entry(account_id.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// 启动全部后台守护循环（5s 用量同步、1s 速率采样、60s 配额刷新、15m 自动订阅刷新、自动线路巡检）
    pub fn start_background_tasks(self: &Arc<Self>) {
        // 首次异步预扫本地会话日志
        {
            let usage = Arc::clone(&self.usage_service);
            tokio::task::spawn_blocking(move || {
                let _ = usage.sync_now();
            });
        }

        // 1s 代理吞吐速率采样器
        {
            let proxy = Arc::clone(&self.proxy_server);
            let ct = self.shutdown_token.clone();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(1));
                loop {
                    tokio::select! {
                        _ = ct.cancelled() => break,
                        _ = ticker.tick() => proxy.sample_throughput_rates(),
                    }
                }
            });
        }

        // 5s 自动增量同步本地会话日志
        {
            let usage = Arc::clone(&self.usage_service);
            let ct = self.shutdown_token.clone();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(5));
                ticker.tick().await;
                loop {
                    tokio::select! {
                        _ = ct.cancelled() => break,
                        _ = ticker.tick() => {
                            let u = Arc::clone(&usage);
                            let _ = tokio::task::spawn_blocking(move || {
                                let _ = u.sync_now();
                            }).await;
                        }
                    }
                }
            });
        }

        // 60s 外部配额 CLI / Claude OAuth / Copilot / Cursor 异步刷新
        if !self.is_verify_only {
            let coord = Arc::clone(self);
            let ct = self.shutdown_token.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = ct.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(4)) => {}
                }
                loop {
                    let live_doc = {
                        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                        HubStateDocument {
                            seats: d.seats.clone(),
                            quota_settings: d.quota_settings.clone(),
                            ..HubStateDocument::default()
                        }
                    };
                    let c1 = coord
                        .external_quota_provider
                        .refresh_async(&live_doc, false)
                        .await;
                    let c2 = coord
                        .claude_oauth_client
                        .refresh_async(&live_doc, false)
                        .await;
                    let c3 = coord
                        .multi_platform_quota_client
                        .refresh_async(&live_doc, false)
                        .await;
                    let c4 = crate::accounts_api::refresh_due_agy_accounts_background(&coord).await;
                    let c5 = crate::multi_accounts_api::refresh_due_multi_platform_accounts_background(&coord).await;
                    if c1 || c2 || c3 || c4 || c5 {
                        coord.bump_revision();
                    }

                    tokio::select! {
                        _ = ct.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                    }
                }
            });
        }

        // 2s 轻量流量感知智能准实时配额刷新守护（仅在产生真实推理下行流量后按 4s 尾随静默 / 45s 长流兜底 + 30s/60s 分级冷却触发）
        if !self.is_verify_only {
            let coord = Arc::clone(self);
            let ct = self.shutdown_token.clone();
            tokio::spawn(async move {
                let mut watcher = SmartQuotaTrafficWatcher::new();
                let mut ticker = tokio::time::interval(Duration::from_secs(2));
                ticker.tick().await;
                loop {
                    tokio::select! {
                        _ = ct.cancelled() => break,
                        _ = ticker.tick() => {
                            let snapshots = coord.proxy_server.get_traffic_snapshots();
                            let smart_enabled = {
                                let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                                d.preferences.account_quota_smart_realtime
                                    && d.preferences.account_quota_refresh_minutes > 0
                                    && !d.accounts.is_empty()
                            };
                            if !smart_enabled {
                                watcher.sync_baselines(&snapshots);
                                continue;
                            }
                            let due_platforms = watcher.observe(&snapshots, Utc::now().timestamp());
                            for (platform, min_cooldown_secs) in due_platforms {
                                let coord_bg = Arc::clone(&coord);
                                tokio::spawn(async move {
                                    let _ = crate::multi_accounts_api::refresh_active_platform_account_smart(
                                        &coord_bg,
                                        platform,
                                        min_cooldown_secs,
                                    )
                                    .await;
                                });
                            }
                        }
                    }
                }
            });
        }

        // 15 分钟订阅自动刷新检查
        {
            let coord = Arc::clone(self);
            let ct = self.shutdown_token.clone();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(15 * 60));
                ticker.tick().await;
                loop {
                    tokio::select! {
                        _ = ct.cancelled() => break,
                        _ = ticker.tick() => {
                            let due_ids: Vec<String> = {
                                let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                                let now = Utc::now().fixed_offset();
                                d.subscriptions
                                    .iter()
                                    .filter(|s| {
                                        s.auto_refresh_hours > 0
                                            && s.last_synced_at.is_none_or(|ts| {
                                                (now - ts).num_seconds()
                                                    >= i64::from(s.auto_refresh_hours) * 3600
                                            })
                                    })
                                    .map(|s| s.id.clone())
                                    .collect()
                            };
                            for sid in due_ids {
                                if ct.is_cancelled() {
                                    break;
                                }
                                if let Ok((_, diff)) = coord.refresh_subscription_by_id(&sid).await {
                                    if !diff.changed_node_ids.is_empty() {
                                        coord.spawn_auto_verify_and_score(
                                            diff.changed_node_ids,
                                            "订阅自动同步",
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            });
        }

        // 后台无感自动线路健康巡检
        if !self.is_verify_only {
            let coord = Arc::clone(self);
            let ct = self.shutdown_token.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = ct.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(20)) => {}
                }
                let mut last_patrol: Option<Instant> = None;
                let mut ticker = tokio::time::interval(Duration::from_secs(30));
                loop {
                    let (enabled, interval_min, iso) = {
                        let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                        (
                            d.isolation.auto_health_check_enabled,
                            d.isolation.auto_health_check_minutes.clamp(1, 60) as u64,
                            d.isolation.clone(),
                        )
                    };

                    let due = last_patrol
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(interval_min * 60));
                    if enabled
                        && coord.manual_verify_running.load(Ordering::SeqCst) == 0
                        && due
                    {
                        let (targets, relay_by_landing) = {
                            let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                            let eff_seats = build_effective_seats(&d);
                            let mut priority_ids = std::collections::HashSet::new();
                            let mut relay_map: HashMap<String, aph_core::ProxyNode> = HashMap::new();
                            for s in eff_seats.iter().filter(|s| s.enabled) {
                                if let Some(ref id) = s.bound_node_id {
                                    priority_ids.insert(id.clone());
                                    if let Some(ref rid) = s.relay_node_id {
                                        if let Some(rn) = d
                                            .nodes
                                            .iter()
                                            .find(|n| &n.id == rid && n.enabled)
                                        {
                                            relay_map
                                                .entry(id.clone())
                                                .or_insert_with(|| rn.clone());
                                        }
                                    }
                                }
                                if let Some(ref id) = s.fallback_node_id {
                                    priority_ids.insert(id.clone());
                                }
                                if let Some(ref id) = s.relay_node_id {
                                    priority_ids.insert(id.clone());
                                }
                                if let Some(ref id) = s.dev_split_node_id {
                                    priority_ids.insert(id.clone());
                                }
                            }
                            let mut prio: Vec<_> = d
                                .nodes
                                .iter()
                                .filter(|n| {
                                    priority_ids.contains(&n.id)
                                        && n.protocol != ProxyProtocol::DIRECT_PHYSICAL
                                        && n.enabled
                                        && !n.is_info_entry()
                                })
                                .cloned()
                                .collect();
                            let mut fill: Vec<_> = d
                                .nodes
                                .iter()
                                .filter(|n| {
                                    !priority_ids.contains(&n.id)
                                        && n.protocol != ProxyProtocol::DIRECT_PHYSICAL
                                        && n.enabled
                                        && !n.is_info_entry()
                                })
                                .cloned()
                                .collect();
                            fill.sort_by_key(|n| n.last_checked_at);
                            prio.extend(fill.into_iter().take(16usize.saturating_sub(prio.len())));
                            prio.truncate(16);
                            (prio, relay_map)
                        };

                        let locked_nic_name = coord.nic_manager.get_locked_adapter().map(|a| a.name);
                        last_patrol = Some(Instant::now());

                        if !targets.is_empty() {
                            let (summary, updated) = coord
                                .health_checker
                                .run_silent_patrol_with_relays(
                                    targets,
                                    &relay_by_landing,
                                    &iso,
                                    locked_nic_name.as_deref(),
                                )
                                .await;
                            if summary.checked_count > 0 {
                                let mut purity_refresh_ids = Vec::new();
                                {
                                    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                                    for un in updated {
                                        if let Some(existing) =
                                            d.nodes.iter_mut().find(|n| n.id == un.id)
                                        {
                                            existing.status = un.status;
                                            existing.latency_ms = un.latency_ms;
                                            existing.jitter_ms = un.jitter_ms;
                                            existing.loss_rate_pct = un.loss_rate_pct;
                                            existing.recent_latencies_ms = un.recent_latencies_ms;
                                            existing.exit_ip = un.exit_ip;
                                            existing.isp_summary = un.isp_summary;
                                            existing.ai_reachability = un.ai_reachability;
                                            existing.last_checked_at = un.last_checked_at;
                                            if existing.status == "online"
                                                && NodePurityAnalyzer::is_valid_public_exit_ip(
                                                    Some(&existing.exit_ip),
                                                )
                                                && NodePurityAnalyzer::needs_refresh(existing, false)
                                            {
                                                purity_refresh_ids.push(existing.id.clone());
                                            }
                                        }
                                    }
                                    let _ = coord.store.save(&d);
                                }
                                coord.bump_revision();
                                HubEventLogger::default_logger().info(
                                    "VERIFY",
                                    format!(
                                        "后台每 {interval_min} 分钟无感自动验真完成：共检测 {} 条（在线 {} / 离线 {}）",
                                        summary.checked_count,
                                        summary.online_count,
                                        summary.offline_count
                                    ),
                                );
                                if !purity_refresh_ids.is_empty() {
                                    coord.spawn_background_purity_refresh(
                                        purity_refresh_ids,
                                        "自动巡检",
                                    );
                                }
                            }
                        }
                    }

                    tokio::select! {
                        _ = ct.cancelled() => break,
                        _ = ticker.tick() => {}
                    }
                }
            });
        }
    }

    pub fn shutdown(&self) {
        self.shutdown_token.cancel();
        self.proxy_server.shutdown();
        self.sidecar.stop();
    }

    pub fn build_merged_live_quotas(&self) -> HashMap<String, LiveQuotaSnapshot> {
        let mut merged = HashMap::new();
        for (k, v) in self.external_quota_provider.get_cached_snapshots() {
            merged.insert(k.to_ascii_lowercase(), v);
        }
        if let Some(c) = self.claude_oauth_client.get_cached_snapshot() {
            merged.entry("claude".to_string()).or_insert(c);
        }
        for (k, v) in self.multi_platform_quota_client.get_cached_snapshots() {
            merged.entry(k.to_ascii_lowercase()).or_insert(v);
        }
        merged
    }

    pub fn invalidate_local_cred_cache(&self) {
        if let Ok(mut guard) = self.local_cred_cache.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.multi_cred_cache.lock() {
            guard.clear();
        }
    }

    /// 5 秒 TTL 缓存读取 Codex / Claude Code / Gemini CLI 当前本机激活凭据摘要
    pub fn read_cached_platform_local_cred(
        &self,
        platform: &str,
    ) -> Option<aph_apps::LocalPlatformCredential> {
        let Some(norm) = aph_apps::normalize_platform_id(platform) else {
            return None;
        };
        if let Ok(guard) = self.multi_cred_cache.lock() {
            if let Some((at, val)) = guard.get(norm) {
                if at.elapsed() < Duration::from_secs(5) {
                    return val.clone();
                }
            }
        }
        let read_keyring = self.custom_user_home.is_none();
        let val = match norm {
            aph_apps::PLATFORM_CODEX => {
                aph_apps::read_local_codex_credential(self.custom_user_home.as_deref())
                    .ok()
                    .flatten()
            }
            aph_apps::PLATFORM_CLAUDE => aph_apps::read_local_claude_credential(
                self.custom_user_home.as_deref(),
                read_keyring,
            )
            .ok()
            .flatten(),
            aph_apps::PLATFORM_GEMINI_CLI => {
                aph_apps::read_local_gemini_cli_credential(self.custom_user_home.as_deref())
                    .ok()
                    .flatten()
            }
            aph_apps::PLATFORM_CURSOR => {
                aph_apps::read_local_cursor_credential(self.custom_user_home.as_deref())
                    .ok()
                    .flatten()
            }
            aph_apps::PLATFORM_COPILOT => {
                aph_apps::read_local_copilot_credential(self.custom_user_home.as_deref())
                    .ok()
                    .flatten()
            }
            aph_apps::PLATFORM_KIRO => {
                aph_apps::read_local_kiro_credential(self.custom_user_home.as_deref())
                    .ok()
                    .flatten()
            }
            aph_apps::PLATFORM_WINDSURF => {
                aph_apps::read_local_windsurf_credential(self.custom_user_home.as_deref())
                    .ok()
                    .flatten()
            }
            aph_apps::PLATFORM_ZED => {
                aph_apps::read_local_zed_credential(self.custom_user_home.as_deref())
                    .ok()
                    .flatten()
            }
            aph_apps::PLATFORM_TRAE => {
                aph_apps::read_local_trae_credential(None, self.custom_user_home.as_deref())
                    .ok()
                    .flatten()
            }
            aph_apps::PLATFORM_CODEBUDDY => {
                aph_apps::read_local_codebuddy_credential(None, self.custom_user_home.as_deref())
                    .ok()
                    .flatten()
            }
            _ => None,
        };
        if let Ok(mut guard) = self.multi_cred_cache.lock() {
            guard.insert(norm.to_string(), (Instant::now(), val.clone()));
        }
        val
    }

    /// 构造指定平台的账号池摘要（覆盖全部 Phase 1 + Phase 2 平台）
    pub fn build_platform_pool_summary(
        &self,
        d: &HubStateDocument,
        platform: &str,
    ) -> PlatformPoolSummaryDto {
        let norm = aph_apps::normalize_platform_id(platform).unwrap_or(aph_apps::PLATFORM_ANTIGRAVITY);
        let cooldown_remaining_secs = crate::multi_accounts_api::platform_rate_limit_cooldown_secs(norm);
        if norm == aph_apps::PLATFORM_ANTIGRAVITY {
            let agy = self.build_account_pool_summary(d);
            let active_mode = agy
                .accounts
                .iter()
                .find(|a| a.is_active)
                .map(|a| a.auth_mode.clone());
            return PlatformPoolSummaryDto {
                platform: norm.to_string(),
                display_name: aph_apps::platform_display_name(norm).to_string(),
                seat_id: aph_apps::platform_primary_seat_id(norm).to_string(),
                total_count: agy.total_count,
                active_account_id: agy.active_account_id,
                active_email: agy.active_email.clone(),
                active_auth_mode: active_mode,
                local_detected: agy.active_email.is_some(),
                cooldown_remaining_secs,
                accounts: agy.accounts,
            };
        }

        let is_cli_api_pool = aph_apps::is_generic_cli_api_key_platform(norm);
        let local = if is_cli_api_pool {
            None
        } else {
            self.read_cached_platform_local_cred(norm)
        };
        let active_email_hint = local.as_ref().map(|c| c.email.as_str());
        let active_rt_hint = local.as_ref().and_then(|c| c.refresh_token.as_deref());
        let active_api_key_hint = local.as_ref().and_then(|c| c.api_key.as_deref());
        let platform_accts: Vec<&aph_core::ManagedAccount> = d
            .accounts
            .iter()
            .filter(|a| aph_apps::normalize_platform_id(&a.platform) == Some(norm))
            .collect();
        let unique_active_id = if is_cli_api_pool {
            platform_accts
                .iter()
                .find(|a| {
                    a.provider_meta
                        .get("active_profile")
                        .is_some_and(|v| v == "true")
                })
                .map(|a| a.id.clone())
        } else {
            crate::accounts_api::select_unique_active_account_id(
                platform_accts.iter().copied(),
                active_email_hint,
                active_rt_hint,
                active_api_key_hint,
            )
        };
        let accounts: Vec<AccountPublicDto> = platform_accts
            .into_iter()
            .map(|a| {
                let mut dto = a.to_public_dto_ext(active_email_hint, active_rt_hint, active_api_key_hint);
                dto.is_active = unique_active_id.as_deref() == Some(a.id.as_str());
                dto
            })
            .collect();
        let active_acct = accounts.iter().find(|a| a.is_active);
        PlatformPoolSummaryDto {
            platform: norm.to_string(),
            display_name: aph_apps::platform_display_name(norm).to_string(),
            seat_id: aph_apps::platform_primary_seat_id(norm).to_string(),
            total_count: accounts.len(),
            active_account_id: active_acct.map(|a| a.id.clone()),
            active_email: active_acct
                .map(|a| a.email.clone())
                .or_else(|| local.as_ref().map(|c| c.email.clone())),
            active_auth_mode: active_acct
                .map(|a| a.auth_mode.clone())
                .or_else(|| local.as_ref().map(|c| c.auth_mode.clone())),
            local_detected: local.is_some() || (is_cli_api_pool && active_acct.is_some()),
            cooldown_remaining_secs,
            accounts,
        }
    }

    /// 查找指定 CLI 席位当前激活的 API Key / 自定义中转档案并构造安全终端注入环境变量 + 脱敏横幅
    /// - 覆盖 Phase 4 全部 9 款通用 CLI，以及 Codex / Gemini CLI 处于 API Key 自定义中转模式时的 Base URL 注入
    pub fn resolve_active_cli_profile_env(
        &self,
        seat_id: &str,
    ) -> Option<(std::collections::BTreeMap<String, String>, String)> {
        let base_seat = seat_id.split(":inst:").next().unwrap_or(seat_id);
        let platform = aph_apps::normalize_platform_id(base_seat)?;
        if aph_apps::is_generic_cli_api_key_platform(platform) {
            let d = self.doc.lock().unwrap_or_else(|e| e.into_inner());
            let active = d
                .accounts
                .iter()
                .find(|a| {
                    aph_apps::normalize_platform_id(&a.platform) == Some(platform)
                        && a.provider_meta
                            .get("active_profile")
                            .is_some_and(|v| v == "true")
                })
                .or_else(|| {
                    d.accounts
                        .iter()
                        .find(|a| aph_apps::normalize_platform_id(&a.platform) == Some(platform))
                })?;
            return aph_apps::build_cli_profile_env_vars(platform, active);
        }

        // Codex / Gemini CLI：若当前本机已切入 API Key 自定义中转档案，启动专线终端时一并注入 Base URL（与配置文件双保险，且自动触发内网 NO_PROXY 穿透）
        if platform == aph_apps::PLATFORM_CODEX || platform == aph_apps::PLATFORM_GEMINI_CLI {
            let local_cred = match platform {
                aph_apps::PLATFORM_CODEX => {
                    aph_apps::read_local_codex_credential(self.custom_user_home.as_deref())
                        .ok()
                        .flatten()
                }
                aph_apps::PLATFORM_GEMINI_CLI => {
                    aph_apps::read_local_gemini_cli_credential(self.custom_user_home.as_deref())
                        .ok()
                        .flatten()
                }
                _ => None,
            }?;
            if !local_cred.auth_mode.eq_ignore_ascii_case("api_key") {
                return None;
            }
            let base_url = local_cred
                .provider_meta
                .get("api_base_url")
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let mut env = std::collections::BTreeMap::new();
            if platform == aph_apps::PLATFORM_CODEX {
                env.insert("OPENAI_BASE_URL".to_string(), base_url.to_string());
            } else {
                env.insert("GOOGLE_GEMINI_BASE_URL".to_string(), base_url.to_string());
                if let Some(m) = local_cred
                    .provider_meta
                    .get("model_override")
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    env.insert("GEMINI_MODEL".to_string(), m.to_string());
                }
            }
            let banner = format!(
                "已挂载 {} 自定义中转端点 -> {}",
                aph_apps::platform_display_name(platform),
                base_url
            );
            return Some((env, banner));
        }

        None
    }

    pub fn build_all_platform_pools(&self, d: &HubStateDocument) -> Vec<PlatformPoolSummaryDto> {
        aph_apps::PHASE1_PLATFORMS
            .iter()
            .map(|p| self.build_platform_pool_summary(d, p))
            .collect()
    }

    /// 5 秒 TTL 缓存读取本机 Antigravity 当前激活凭据摘要（仅 email 与 rt 用于匹配，绝不暴露前端）
    pub fn read_cached_local_active_hints(&self) -> (Option<String>, Option<String>) {
        if let Ok(guard) = self.local_cred_cache.lock() {
            if let Some((at, ref em, ref rt)) = *guard {
                if at.elapsed() < Duration::from_secs(5) {
                    return (em.clone(), rt.clone());
                }
            }
        }
        let read_keyring = self.custom_user_home.is_none();
        let (email_hint, rt_hint) = match read_local_antigravity_credential(
            self.custom_user_home.as_deref(),
            read_keyring,
        ) {
            Ok(Some(bundle)) => {
                let email = bundle.email.or_else(|| {
                    bundle
                        .id_token
                        .as_deref()
                        .and_then(decode_jwt_email_unverified)
                        .map(|(e, _)| e)
                });
                (email, Some(bundle.refresh_token))
            }
            _ => (None, None),
        };
        if let Ok(mut guard) = self.local_cred_cache.lock() {
            *guard = Some((Instant::now(), email_hint.clone(), rt_hint.clone()));
        }
        (email_hint, rt_hint)
    }

    pub fn build_account_pool_summary(&self, d: &HubStateDocument) -> AccountPoolSummaryDto {
        let (active_email_hint, active_rt_hint) = self.read_cached_local_active_hints();
        let agy_accts: Vec<&aph_core::ManagedAccount> = d
            .accounts
            .iter()
            .filter(|a| a.platform.eq_ignore_ascii_case("antigravity"))
            .collect();
        let unique_active_id = crate::accounts_api::select_unique_active_account_id(
            agy_accts.iter().copied(),
            active_email_hint.as_deref(),
            active_rt_hint.as_deref(),
            None,
        );
        let accounts: Vec<AccountPublicDto> = agy_accts
            .into_iter()
            .map(|a| {
                let mut dto = a.to_public_dto(active_email_hint.as_deref(), active_rt_hint.as_deref());
                dto.is_active = unique_active_id.as_deref() == Some(a.id.as_str());
                dto
            })
            .collect();
        let active_acct = accounts.iter().find(|a| a.is_active);
        AccountPoolSummaryDto {
            total_count: accounts.len(),
            active_account_id: active_acct.map(|a| a.id.clone()),
            active_email: active_acct
                .map(|a| a.email.clone())
                .or(active_email_hint),
            accounts,
        }
    }

    /// 构造总览完整 JSON 负载（锁外采集网卡、进程接管、流量与配额快照）
    pub fn build_overview_payload(&self) -> Value {
        let (iso_snap, mut ordered_seats, inst_snap, pref_snap, redacted_nodes, sub_dtos, account_pool, platform_pools, mut quota_doc_snap) = {
            let d = self.doc.lock().unwrap_or_else(|e| e.into_inner());
            let mut seats = d.seats.clone();
            seats.sort_by(|a, b| {
                (if a.is_pinned { 0 } else { 1 })
                    .cmp(&(if b.is_pinned { 0 } else { 1 }))
                    .then_with(|| a.sort_order.cmp(&b.sort_order))
            });
            let quota_doc = HubStateDocument {
                seats: seats.clone(),
                instances: d.instances.clone(),
                nodes: d.nodes.clone(),
                subscriptions: d.subscriptions.clone(),
                quota_settings: d.quota_settings.clone(),
                ..HubStateDocument::default()
            };
            let pool = self.build_account_pool_summary(&d);
            let multi_pools = self.build_all_platform_pools(&d);
            (
                d.isolation.to_redacted_copy(),
                seats,
                d.instances.clone(),
                d.preferences.to_redacted_copy(),
                d.nodes.iter().map(|n| n.to_redacted_copy()).collect::<Vec<_>>(),
                d.subscriptions.iter().map(|s| s.to_public_dto()).collect::<Vec<_>>(),
                pool,
                multi_pools,
                quota_doc,
            )
        };

        let locked_nic = self.nic_manager.get_locked_adapter();
        let traffic = self.proxy_server.get_traffic_snapshots();
        let adapters = self.nic_manager.get_adapters();
        let excluded_virtuals: Vec<_> = adapters
            .into_iter()
            .filter(|a| a.is_virtual_or_tunnel && a.status == "Up")
            .collect();
        let seat_takeovers = self.takeover_service.inspect_all(&ordered_seats);
        ordered_seats = self.usage_service.order_seats(
            &ordered_seats,
            Some(&pref_snap.seat_sort_mode),
            Some(&traffic),
            Some(&seat_takeovers),
            None,
            None,
        );
        quota_doc_snap.seats = ordered_seats.clone();

        let primary_claude = ordered_seats.iter().find(|s| s.id == "claude");
        let agy_seat = ordered_seats.iter().find(|s| s.id == "agy");
        let cli_snippets = build_cli_snippets(primary_claude, agy_seat);
        let live_quotas = self.build_merged_live_quotas();
        let quota_summary = self.usage_service.build_quota_overview(
            &quota_doc_snap,
            &traffic,
            Some(&seat_takeovers),
            None,
            None,
            None,
            Some(&live_quotas),
        );
        let seat_risk_alerts = NodePurityAnalyzer::evaluate_seat_risks(
            &ordered_seats,
            &inst_snap,
            &quota_doc_snap.nodes,
            None,
        );

        let mem = sample_process_memory_snapshot();

        json!({
            "project": ProjectMetadata::to_dto(),
            "os": if cfg!(target_os = "macos") { "mac" } else { "win" },
            "arch": std::env::consts::ARCH,
            "memoryMb": mem.core_mb,
            "totalMemoryMb": mem.tree_mb,
            "processTreeCount": mem.tree_count,
            "lockedNic": locked_nic,
            "hasDetectedTunnel": self.nic_manager.has_detected_clash_or_tunnel(),
            "excludedVirtualNics": excluded_virtuals,
            "isolation": iso_snap,
            "seats": ordered_seats,
            "instances": inst_snap,
            "preferences": pref_snap,
            "nodes": redacted_nodes,
            "subscriptions": sub_dtos,
            "accountPool": account_pool,
            "platformPools": platform_pools,
            "trafficSnapshots": traffic,
            "seatTakeovers": seat_takeovers,
            "quotaSummary": quota_summary,
            "seatRiskAlerts": seat_risk_alerts,
            "sidecarEngine": self.sidecar.get_status(),
            "cliSnippets": cli_snippets,
        })
    }

    /// 共享 WebSocket 广播帧缓存（同 revision 在 900ms 内多客户端复用同一份 UTF-8 JSON 字符串）
    pub fn get_or_build_ws_overview_frame(&self, cur_rev: i64) -> String {
        if let Ok(guard) = self.ws_cache.lock() {
            if let Some(ref c) = *guard {
                if c.rev == cur_rev && c.cached_at.elapsed() < Duration::from_millis(900) {
                    return c.bytes.clone();
                }
            }
        }
        let payload = self.build_overview_payload();
        let frame = json!({
            "type": "overview",
            "revision": cur_rev,
            "data": payload
        })
        .to_string();
        if let Ok(mut guard) = self.ws_cache.lock() {
            *guard = Some(WsOverviewCache {
                rev: cur_rev,
                cached_at: Instant::now(),
                bytes: frame.clone(),
            });
        }
        frame
    }

    pub fn resolve_fallback_local_proxy_url(&self) -> Option<String> {
        let d = self.doc.lock().unwrap_or_else(|e| e.into_inner());
        let node_by_id: HashMap<String, _> = d
            .nodes
            .iter()
            .map(|n| (n.id.to_ascii_lowercase(), n))
            .collect();
        let seat = d.seats.iter().find(|s| {
            s.enabled
                && s.bound_node_id
                    .as_deref()
                    .and_then(|id| node_by_id.get(&id.to_ascii_lowercase()))
                    .is_some_and(|bn| {
                        bn.protocol != ProxyProtocol::DIRECT_PHYSICAL && bn.status == "online"
                    })
        });
        seat.map(|s| format!("http://127.0.0.1:{}", s.local_port))
    }

    /// 按订阅 ID 刷新订阅源并原子更新拓扑与流量提示
    pub async fn refresh_subscription_by_id(
        &self,
        sub_id: &str,
    ) -> Result<(SubscriptionSource, SyncDiffResult), (Option<SubscriptionSource>, String)> {
        let sub_snap = {
            let d = self.doc.lock().unwrap_or_else(|e| e.into_inner());
            d.subscriptions
                .iter()
                .find(|s| s.id == sub_id)
                .cloned()
        };
        let Some(sub_snap) = sub_snap else {
            return Err((None, "未找到对应订阅源".to_string()));
        };

        let _permit = self
            .sub_refresh_gate
            .acquire()
            .await
            .map_err(|_| (Some(sub_snap.clone()), "订阅刷新信号量已关闭".to_string()))?;

        match ProxyNodeImporter::fetch_subscription_with_meta_checked(
            &sub_snap.url,
            sub_snap.proxy_url.as_deref(),
            self.allow_loopback_subscription,
        )
        .await
        {
            Ok(fetched) => {
                let parsed = ProxyNodeImporter::parse(
                    &fetched.raw_content,
                    ProxyProtocol::SOCKS5,
                    &sub_snap.group,
                    None,
                );
                let valid_nodes: Vec<_> = parsed
                    .items
                    .into_iter()
                    .filter_map(|i| i.node)
                    .collect();
                let node_hint = SubscriptionTrafficParser::extract_hints_from_nodes(&valid_nodes);

                let mut d = self.doc.lock().unwrap_or_else(|e| e.into_inner());
                let Some(idx) = d.subscriptions.iter().position(|s| s.id == sub_id) else {
                    return Err((None, "订阅源已被删除".to_string()));
                };
                if d.subscriptions[idx].name.trim().is_empty() {
                    d.subscriptions[idx].name = fetched.suggested_name.clone();
                }
                let mut sub_clone = d.subscriptions[idx].clone();
                let diff =
                    SubscriptionSyncEngine::merge_parsed_nodes(&mut d, &mut sub_clone, valid_nodes);
                SubscriptionTrafficParser::apply_traffic_hints(
                    &mut sub_clone,
                    &fetched.header_traffic,
                    &node_hint,
                );
                d.subscriptions[idx] = sub_clone.clone();
                let _ = self.store.save(&d);
                if !self.is_verify_only {
                    let eff = build_effective_seats(&d);
                    self.proxy_server.update_topology(&eff, &d.nodes, &d.isolation);
                }
                self.bump_revision();
                Ok((sub_clone, diff))
            }
            Err(err) => {
                let updated_sub = {
                    let mut d = self.doc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(s) = d.subscriptions.iter_mut().find(|s| s.id == sub_id) {
                        s.last_error = Some(err.clone());
                        let cloned = s.clone();
                        let _ = self.store.save(&d);
                        Some(cloned)
                    } else {
                        None
                    }
                };
                HubEventLogger::default_logger()
                    .error("SUB", format!("订阅源「{}」刷新失败：{err}", sub_snap.name));
                Err((updated_sub, err))
            }
        }
    }

    /// 异步流水线：对新增/配置变更节点自动执行「直连验真 → 在线节点纯净度评分」，逐批增量写回并推送前端刷新
    pub fn spawn_auto_verify_and_score(
        self: &Arc<Self>,
        node_ids: Vec<String>,
        reason: &'static str,
    ) {
        if self.is_verify_only || node_ids.is_empty() {
            return;
        }
        let id_set: HashSet<String> = node_ids.into_iter().collect();
        let coord = Arc::clone(self);
        let ct = self.shutdown_token.clone();
        tokio::spawn(async move {
            let (targets, iso, locked_nic_name) = {
                let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                let list: Vec<_> = d
                    .nodes
                    .iter()
                    .filter(|n| {
                        id_set.contains(&n.id)
                            && n.enabled
                            && n.protocol != ProxyProtocol::DIRECT_PHYSICAL
                            && !n.is_info_entry()
                            && (!n.allow_insecure || n.insecure_approved)
                    })
                    .cloned()
                    .collect();
                (
                    list,
                    d.isolation.clone(),
                    coord.nic_manager.get_locked_adapter().map(|a| a.name),
                )
            };
            if targets.is_empty() {
                return;
            }

            let l2_targets: Vec<_> = targets
                .iter()
                .filter(|n| n.requires_sidecar_engine())
                .cloned()
                .collect();
            let l2_ids: Vec<String> = l2_targets.iter().map(|n| n.id.clone()).collect();
            let mut sidecar_prepared = false;
            if !l2_targets.is_empty() && coord.sidecar.get_status().installed {
                let sidecar = Arc::clone(&coord.sidecar);
                let l2_clone = l2_targets.clone();
                let nic_clone = locked_nic_name.clone();
                let iso_clone = iso.clone();
                sidecar_prepared = tokio::task::spawn_blocking(move || {
                    sidecar
                        .ensure_ephemeral_nodes_ready(
                            &l2_clone,
                            nic_clone.as_deref(),
                            &iso_clone,
                            None,
                        )
                        .is_ok()
                })
                .await
                .unwrap_or(false);
            }

            let gate = Arc::new(Semaphore::new(6));
            let mut set = tokio::task::JoinSet::new();
            for mut n in targets.clone() {
                let checker = Arc::clone(&coord.health_checker);
                let sem = Arc::clone(&gate);
                let iso_c = iso.clone();
                let ct_c = ct.clone();
                set.spawn(async move {
                    if ct_c.is_cancelled() {
                        return None;
                    }
                    let Ok(_permit) = sem.acquire_owned().await else {
                        return None;
                    };
                    if ct_c.is_cancelled() {
                        return None;
                    }
                    Some(checker.verify_node(&mut n, &iso_c).await)
                });
            }

            let mut checked = 0usize;
            let mut online_ids = Vec::new();
            while let Some(joined) = set.join_next().await {
                if ct.is_cancelled() {
                    break;
                }
                let Ok(Some(v)) = joined else {
                    continue;
                };
                checked += 1;
                if v.status == "online"
                    && NodePurityAnalyzer::is_valid_public_exit_ip(Some(&v.exit_ip))
                {
                    online_ids.push(v.id.clone());
                }
                {
                    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(orig) = d.nodes.iter_mut().find(|x| x.id == v.id) {
                        orig.status = v.status;
                        orig.latency_ms = v.latency_ms;
                        orig.jitter_ms = v.jitter_ms;
                        orig.loss_rate_pct = v.loss_rate_pct;
                        orig.recent_latencies_ms = v.recent_latencies_ms;
                        orig.exit_ip = v.exit_ip;
                        orig.isp_summary = v.isp_summary;
                        orig.ai_reachability = v.ai_reachability;
                        orig.last_checked_at = v.last_checked_at;
                    }
                    if checked % 4 == 0 {
                        let _ = coord.store.save(&d);
                    }
                }
                coord.bump_revision();
            }

            if sidecar_prepared && !l2_ids.is_empty() {
                coord.sidecar.release_ephemeral_nodes(Some(&l2_ids));
            }

            {
                let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                let _ = coord.store.save(&d);
            }
            coord.bump_revision();

            HubEventLogger::default_logger().info(
                "VERIFY",
                format!(
                    "{reason}自动验真完成：共 {} 条，在线且获取公网出口 {} 条",
                    checked,
                    online_ids.len()
                ),
            );

            if !online_ids.is_empty() && !ct.is_cancelled() {
                coord.spawn_background_purity_refresh(online_ids, reason);
            }
        });
    }

    /// 异步对指定在线节点补齐或刷新五维纯净度评分（自动跳过无需刷新项，底层同 IP 去重防限流）
    pub fn spawn_background_purity_refresh(
        self: &Arc<Self>,
        node_ids: Vec<String>,
        reason: &'static str,
    ) {
        if self.is_verify_only || node_ids.is_empty() {
            return;
        }
        let id_set: HashSet<String> = node_ids.into_iter().collect();
        let coord = Arc::clone(self);
        let ct = self.shutdown_token.clone();
        tokio::spawn(async move {
            let (targets, iso) = {
                let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                let list: Vec<_> = d
                    .nodes
                    .iter()
                    .filter(|n| {
                        id_set.contains(&n.id)
                            && n.protocol != ProxyProtocol::DIRECT_PHYSICAL
                            && !n.is_info_entry()
                            && NodePurityAnalyzer::is_valid_public_exit_ip(Some(&n.exit_ip))
                            && NodePurityAnalyzer::needs_refresh(n, false)
                    })
                    .cloned()
                    .collect();
                (list, d.isolation.clone())
            };
            if targets.is_empty() {
                return;
            }

            let gate = Arc::new(Semaphore::new(3));
            let mut set = tokio::task::JoinSet::new();
            for n in targets.clone() {
                let sem = Arc::clone(&gate);
                let iso_c = iso.clone();
                let ct_c = ct.clone();
                set.spawn(async move {
                    if ct_c.is_cancelled() {
                        return None;
                    }
                    let Ok(_permit) = sem.acquire_owned().await else {
                        return None;
                    };
                    if ct_c.is_cancelled() {
                        return None;
                    }
                    let report = NodePurityAnalyzer::analyze_node(&n, &iso_c).await?;
                    Some((n.id, report))
                });
            }

            let mut updated_cnt = 0usize;
            while let Some(joined) = set.join_next().await {
                if ct.is_cancelled() {
                    break;
                }
                let Ok(Some((nid, report))) = joined else {
                    continue;
                };
                updated_cnt += 1;
                {
                    let mut d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(orig) = d.nodes.iter_mut().find(|x| x.id == nid) {
                        orig.purity = Some(report);
                    }
                    if updated_cnt % 4 == 0 {
                        let _ = coord.store.save(&d);
                    }
                }
                coord.bump_revision();
            }

            if updated_cnt > 0 {
                {
                    let d = coord.doc.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = coord.store.save(&d);
                }
                coord.bump_revision();
                HubEventLogger::default_logger().info(
                    "PURITY",
                    format!(
                        "{reason}自动纯净度体检完成：已更新 {updated_cnt}/{} 条在线线路评分",
                        targets.len()
                    ),
                );
            }
        });
    }
}

pub fn build_effective_seats(d: &HubStateDocument) -> Vec<AppSeat> {
    let mut ordered = d.seats.clone();
    ordered.sort_by(|a, b| {
        (if a.is_pinned { 0 } else { 1 })
            .cmp(&(if b.is_pinned { 0 } else { 1 }))
            .then_with(|| a.sort_order.cmp(&b.sort_order))
    });
    for inst in &d.instances {
        if let Some(base) = d
            .seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(&inst.base_seat_id))
        {
            ordered.push(inst.to_virtual_seat(base));
        }
    }
    ordered
}

pub fn build_cli_snippets(
    primary_claude_seat: Option<&AppSeat>,
    agy_seat: Option<&AppSeat>,
) -> HashMap<String, String> {
    let claude_port = primary_claude_seat.map(|s| s.local_port).unwrap_or(17891);
    let agy_port = agy_seat.map(|s| s.local_port).unwrap_or(17893);

    let mut map = HashMap::new();
    map.insert(
        "ps".to_string(),
        format!(
            "# Windows PowerShell 独立 AI 专线注入（不改系统代理，绕过 Clash）\n\
             $env:HTTPS_PROXY=\"http://127.0.0.1:{claude_port}\"\n\
             $env:HTTP_PROXY=\"http://127.0.0.1:{claude_port}\"\n\
             $env:ALL_PROXY=\"socks5h://127.0.0.1:{claude_port}\"\n\
             $env:NO_PROXY=\"localhost,127.0.0.1,192.168.0.0/16,10.0.0.0/8\"\n\
             claude"
        ),
    );
    map.insert(
        "zsh".to_string(),
        format!(
            "# macOS / Zsh 独立 AI 专线注入（不影响系统与 Clash/Surge）\n\
             export HTTPS_PROXY=\"http://127.0.0.1:{claude_port}\"\n\
             export HTTP_PROXY=\"http://127.0.0.1:{claude_port}\"\n\
             export ALL_PROXY=\"socks5h://127.0.0.1:{claude_port}\"\n\
             export NO_PROXY=\"localhost,127.0.0.1,.local\"\n\
             claude"
        ),
    );
    map.insert(
        "claude".to_string(),
        format!(
            "// ~/.claude/settings.json（独立锁定 Claude Code 出口）\n\
             {{\n\
               \"env\": {{\n\
                 \"HTTPS_PROXY\": \"http://127.0.0.1:{claude_port}\",\n\
                 \"HTTP_PROXY\": \"http://127.0.0.1:{claude_port}\",\n\
                 \"NO_PROXY\": \"localhost,127.0.0.1\"\n\
               }}\n\
             }}"
        ),
    );
    map.insert(
        "agy".to_string(),
        format!(
            "# Antigravity 独立端口隔离参数（不经过 Clash 7897）\n\
             Antigravity --proxy-server=\"socks5://127.0.0.1:{agy_port}\"\n\
             # 或在 IDE Proxy 设置中填入：\n\
             # http://127.0.0.1:{agy_port}"
        ),
    );
    map
}

#[derive(Debug, Clone, Copy)]
struct MemorySnapshot {
    core_mb: f64,
    tree_mb: f64,
    tree_count: usize,
}

struct ProcessMemorySampler {
    sys: System,
    last_core_at: Option<Instant>,
    last_tree_at: Option<Instant>,
    cached: MemorySnapshot,
}

fn sample_process_memory_snapshot() -> MemorySnapshot {
    static SAMPLER: OnceLock<Mutex<ProcessMemorySampler>> = OnceLock::new();
    let mutex = SAMPLER.get_or_init(|| {
        Mutex::new(ProcessMemorySampler {
            sys: System::new(),
            last_core_at: None,
            last_tree_at: None,
            cached: MemorySnapshot {
                core_mb: 0.0,
                tree_mb: 0.0,
                tree_count: 1,
            },
        })
    });

    let Ok(mut state) = mutex.lock() else {
        return MemorySnapshot {
            core_mb: 0.0,
            tree_mb: 0.0,
            tree_count: 1,
        };
    };

    let pid = Pid::from_u32(std::process::id());
    let need_tree = state
        .last_tree_at
        .is_none_or(|t| t.elapsed() >= Duration::from_secs(6));
    let need_core = need_tree
        || state
            .last_core_at
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(1200));

    if need_tree {
        // 每 6 秒以最轻量 ProcessRefreshKind::nothing().with_memory() 采样整棵进程树（含 WebView2 子进程）
        state.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        let mut children_map: HashMap<Pid, Vec<Pid>> = HashMap::new();
        for (p, info) in state.sys.processes() {
            if let Some(parent) = info.parent() {
                children_map.entry(parent).or_default().push(*p);
            }
        }
        let mut visited: HashSet<Pid> = HashSet::new();
        let mut queue: VecDeque<Pid> = VecDeque::new();
        queue.push_back(pid);
        visited.insert(pid);
        let mut total_bytes: u64 = 0;
        let mut core_bytes: u64 = 0;
        while let Some(cur) = queue.pop_front() {
            if let Some(proc_info) = state.sys.process(cur) {
                let m = proc_info.memory();
                total_bytes = total_bytes.saturating_add(m);
                if cur == pid {
                    core_bytes = m;
                }
            }
            if let Some(kids) = children_map.get(&cur) {
                for &k in kids {
                    if visited.insert(k) {
                        queue.push_back(k);
                    }
                }
            }
        }
        let now = Instant::now();
        state.last_tree_at = Some(now);
        state.last_core_at = Some(now);
        state.cached = MemorySnapshot {
            core_mb: ((core_bytes as f64 / 1024.0 / 1024.0) * 10.0).round() / 10.0,
            tree_mb: ((total_bytes as f64 / 1024.0 / 1024.0) * 10.0).round() / 10.0,
            tree_count: visited.len().max(1),
        };
    } else if need_core {
        // 高频期仅刷新自身单个 PID 内存，零全表扫描
        state.sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            false,
            ProcessRefreshKind::nothing().with_memory(),
        );
        let core_bytes = state.sys.process(pid).map(|p| p.memory()).unwrap_or(0);
        state.cached.core_mb = ((core_bytes as f64 / 1024.0 / 1024.0) * 10.0).round() / 10.0;
        state.last_core_at = Some(Instant::now());
    }

    state.cached
}


/// 流量感知智能准实时配额刷新：判定为有效 AI 推理响应的最小累计下行字节阈值（1.5 KB，过滤 TCP Keep-Alive/心跳小包）
pub const SMART_QUOTA_MIN_RX_DELTA_BYTES: i64 = 1536;
/// 流式输出结束后的尾随静默等待窗口（秒）：等待官方服务端完成本轮扣费结算再查配额
pub const SMART_QUOTA_TRAILING_QUIET_SECS: i64 = 4;
/// 连续不间断 Agent 长任务的最大等待上限（秒）：避免数分钟持续流式期间长时间不更新进度
pub const SMART_QUOTA_MAX_CONTINUOUS_STREAM_SECS: i64 = 45;
/// Tier A 官方高频耐受接口（Antigravity / Codex / Gemini CLI / Zed / Trae / CodeBuddy）最小防抖冷却（秒）
pub const SMART_QUOTA_TIER_A_COOLDOWN_SECS: i64 = 30;
/// Tier B Usage 限流敏感接口（Claude / Cursor / Copilot / Kiro / Windsurf）最小防抖冷却（秒）
pub const SMART_QUOTA_TIER_B_COOLDOWN_SECS: i64 = 60;

/// 将席位 ID（兼容 `:inst:*` 多开隔离实例）映射到对应的账号池平台 ID
pub fn seat_id_to_smart_quota_platform(seat_id: &str) -> Option<&'static str> {
    let base = seat_id.split(":inst:").next().unwrap_or(seat_id);
    match base.to_ascii_lowercase().as_str() {
        "agy" | "antigravity" => Some("antigravity"),
        "claude" | "claude-desktop" => Some("claude"),
        "chatgpt" | "chatgpt-desktop" | "codex" => Some("codex"),
        "gemini-cli" => Some("gemini-cli"),
        "cursor" => Some("cursor"),
        "vscode-copilot" => Some("copilot"),
        "kiro" => Some("kiro"),
        "windsurf" => Some("windsurf"),
        "zed" => Some("zed"),
        "trae" => Some("trae"),
        "codebuddy" => Some("codebuddy"),
        _ => None,
    }
}

/// 返回指定平台的智能准实时刷新最小冷却时间（秒）
pub fn smart_quota_min_cooldown_secs(platform: &str) -> i64 {
    match platform.to_ascii_lowercase().as_str() {
        "claude" | "cursor" | "copilot" | "kiro" | "windsurf" => SMART_QUOTA_TIER_B_COOLDOWN_SECS,
        _ => SMART_QUOTA_TIER_A_COOLDOWN_SECS,
    }
}

#[derive(Debug, Default, Clone)]
struct PlatformTrafficWatchState {
    last_total_rx: i64,
    accumulated_rx_delta: i64,
    dirty_pending: bool,
    dirty_since_secs: Option<i64>,
    last_activity_secs: Option<i64>,
    last_triggered_secs: Option<i64>,
    initialized: bool,
}

/// 流量感知智能准实时配额刷新纯状态机（无 I/O、完全确定性，便于独立单元测试）
#[derive(Debug, Default)]
pub struct SmartQuotaTrafficWatcher {
    platforms: HashMap<&'static str, PlatformTrafficWatchState>,
}

impl SmartQuotaTrafficWatcher {
    pub fn new() -> Self {
        Self::default()
    }

    fn aggregate_platform_rx(snapshots: &[SeatTrafficSnapshot]) -> HashMap<&'static str, i64> {
        let mut totals: HashMap<&'static str, i64> = HashMap::new();
        for snap in snapshots {
            if let Some(platform) = seat_id_to_smart_quota_platform(&snap.seat_id) {
                let entry = totals.entry(platform).or_insert(0);
                *entry = entry.saturating_add(snap.bytes_rx.max(0));
            }
        }
        totals
    }

    /// 同步当前各平台流量基线并清空挂起状态（用于智能实时关闭期间，避免重新开启时把历史流量误判为新对话）
    pub fn sync_baselines(&mut self, snapshots: &[SeatTrafficSnapshot]) {
        let totals = Self::aggregate_platform_rx(snapshots);
        for (platform, total_rx) in totals {
            let st = self.platforms.entry(platform).or_default();
            st.last_total_rx = total_rx;
            st.accumulated_rx_delta = 0;
            st.dirty_pending = false;
            st.dirty_since_secs = None;
            st.last_activity_secs = None;
            st.initialized = true;
        }
    }

    /// 推进一轮 2s 流量观测，返回本轮通过防抖与分级冷却护栏、需要立即定向刷新激活号的 `(platform, min_cooldown_secs)` 列表
    pub fn observe(
        &mut self,
        snapshots: &[SeatTrafficSnapshot],
        now_secs: i64,
    ) -> Vec<(&'static str, i64)> {
        let totals = Self::aggregate_platform_rx(snapshots);
        let mut all_keys: Vec<&'static str> = self.platforms.keys().copied().collect();
        for &p in totals.keys() {
            if !all_keys.contains(&p) {
                all_keys.push(p);
            }
        }
        all_keys.sort_unstable();

        let mut triggered = Vec::new();
        for platform in all_keys {
            let st = self.platforms.entry(platform).or_default();
            let current_rx = totals.get(platform).copied().unwrap_or(st.last_total_rx);

            if !st.initialized {
                st.last_total_rx = current_rx;
                st.initialized = true;
                continue;
            }

            let step_delta = if current_rx >= st.last_total_rx {
                current_rx - st.last_total_rx
            } else {
                // 监听器重建导致计数归零时平滑重置基线
                0
            };
            st.last_total_rx = current_rx;

            if step_delta > 0 {
                st.accumulated_rx_delta = st.accumulated_rx_delta.saturating_add(step_delta);
                st.last_activity_secs = Some(now_secs);
                if !st.dirty_pending && st.accumulated_rx_delta >= SMART_QUOTA_MIN_RX_DELTA_BYTES {
                    st.dirty_pending = true;
                    st.dirty_since_secs = Some(now_secs);
                }
            }

            if st.dirty_pending {
                let quiet_elapsed = now_secs.saturating_sub(st.last_activity_secs.unwrap_or(now_secs));
                let stream_elapsed = now_secs.saturating_sub(st.dirty_since_secs.unwrap_or(now_secs));
                let cooldown = smart_quota_min_cooldown_secs(platform);
                let cooldown_ok = st
                    .last_triggered_secs
                    .is_none_or(|last| now_secs.saturating_sub(last) >= cooldown);

                if cooldown_ok
                    && (quiet_elapsed >= SMART_QUOTA_TRAILING_QUIET_SECS
                        || stream_elapsed >= SMART_QUOTA_MAX_CONTINUOUS_STREAM_SECS)
                {
                    st.dirty_pending = false;
                    st.dirty_since_secs = None;
                    st.accumulated_rx_delta = 0;
                    st.last_triggered_secs = Some(now_secs);
                    triggered.push((platform, cooldown));
                }
            }
        }

        triggered
    }
}


#[cfg(test)]
mod smart_quota_tests {
    use super::*;

    fn snap(seat_id: &str, bytes_rx: i64) -> SeatTrafficSnapshot {
        SeatTrafficSnapshot {
            seat_id: seat_id.to_string(),
            bytes_rx,
            ..SeatTrafficSnapshot::default()
        }
    }

    #[test]
    fn smart_quota_watcher_filters_small_heartbeats_and_waits_for_trailing_quiet() {
        let mut w = SmartQuotaTrafficWatcher::new();

        // t=100: 首次采样记录存量基线（哪怕已有 50MB 历史流量也绝不误触发）
        assert!(w.observe(&[snap("agy", 50_000_000)], 100).is_empty());

        // t=102..110: 小于 1.5KB 的 TCP 心跳噪音绝不触发刷新
        assert!(w.observe(&[snap("agy", 50_000_800)], 102).is_empty());
        assert!(w.observe(&[snap("agy", 50_001_200)], 110).is_empty());

        // t=120..124: AI 开始流式回复（累计新增 4KB > 1.5KB），流式进行中不抢刷
        assert!(w.observe(&[snap("agy", 50_004_000)], 120).is_empty());
        assert!(w.observe(&[snap("agy", 50_008_000)], 122).is_empty());
        assert!(w.observe(&[snap("agy", 50_010_000)], 124).is_empty());

        // t=126: 仅静默 2s (< 4s)，仍等待官方结算
        assert!(w.observe(&[snap("agy", 50_010_000)], 126).is_empty());

        // t=128: 静默满 4s，精准触发 1 次（Tier A = 30s 冷却）
        let due = w.observe(&[snap("agy", 50_010_000)], 128);
        assert_eq!(due, vec![("antigravity", SMART_QUOTA_TIER_A_COOLDOWN_SECS)]);

        // t=130..140: 后续空闲期间绝不重复触发
        assert!(w.observe(&[snap("agy", 50_010_000)], 130).is_empty());
        assert!(w.observe(&[snap("agy", 50_010_000)], 140).is_empty());
    }

    #[test]
    fn smart_quota_watcher_enforces_tier_cooldowns_merges_bursts_and_supports_long_stream() {
        let mut w = SmartQuotaTrafficWatcher::new();
        assert!(w
            .observe(&[snap("agy", 0), snap("claude-desktop", 0)], 1000)
            .is_empty());

        // Tier A (antigravity, 30s) 与 Tier B (claude, 60s) 同时完成第一轮对话
        assert!(w
            .observe(&[snap("agy", 4096), snap("claude-desktop", 4096)], 1002)
            .is_empty());
        let first = w.observe(&[snap("agy", 4096), snap("claude-desktop", 4096)], 1006);
        assert_eq!(
            first,
            vec![
                ("antigravity", SMART_QUOTA_TIER_A_COOLDOWN_SECS),
                ("claude", SMART_QUOTA_TIER_B_COOLDOWN_SECS),
            ]
        );

        // 冷却期内再次发生连续对话（t=1015 结束），两个平台均被防抖合并，但保留 pending 标记
        assert!(w
            .observe(&[snap("agy", 12000), snap("claude-desktop", 12000)], 1015)
            .is_empty());
        assert!(w
            .observe(&[snap("agy", 12000), snap("claude-desktop", 12000)], 1025)
            .is_empty());

        // t=1036: 距 1006 满 30s，Tier A (antigravity) 冷却到期自动补刷 1 次；Tier B (claude) 仍在 60s 冷却内
        let t30 = w.observe(&[snap("agy", 12000), snap("claude-desktop", 12000)], 1036);
        assert_eq!(t30, vec![("antigravity", SMART_QUOTA_TIER_A_COOLDOWN_SECS)]);

        // t=1066: 距 1006 满 60s，Tier B (claude) 冷却到期自动补刷 1 次
        let t60 = w.observe(&[snap("agy", 12000), snap("claude-desktop", 12000)], 1066);
        assert_eq!(t60, vec![("claude", SMART_QUOTA_TIER_B_COOLDOWN_SECS)]);

        // 验证超长连续流式任务（每 2s 持续吐字、从未出现 4s 静默）在持续满 45s 时兜底同步一次中间进度
        let mut rx = 12000;
        let mut long_stream_triggers = Vec::new();
        for t in (1100..=1150).step_by(2) {
            rx += 2048;
            let res = w.observe(&[snap("agy", rx), snap("claude-desktop", 12000)], t);
            if !res.is_empty() {
                long_stream_triggers.push((t, res));
            }
        }
        assert_eq!(long_stream_triggers.len(), 1);
        assert_eq!(long_stream_triggers[0].0, 1146);
        assert_eq!(
            long_stream_triggers[0].1,
            vec![("antigravity", SMART_QUOTA_TIER_A_COOLDOWN_SECS)]
        );
    }

    #[test]
    fn smart_quota_watcher_aggregates_multi_instances_and_respects_baseline_sync_when_disabled() {
        let mut w = SmartQuotaTrafficWatcher::new();
        // 关闭状态下 sync_baselines 吞掉存量与增量，重新开启后绝不误触发
        w.sync_baselines(&[snap("agy", 100), snap("agy:inst:work", 200)]);
        w.sync_baselines(&[snap("agy", 50_000), snap("agy:inst:work", 80_000)]);
        assert!(w
            .observe(&[snap("agy", 50_000), snap("agy:inst:work", 80_000)], 2000)
            .is_empty());

        // 多开隔离实例产生推理流量也应正确映射并触发对应平台刷新
        assert!(w
            .observe(&[snap("agy", 50_000), snap("agy:inst:work", 83_000)], 2002)
            .is_empty());
        let due = w.observe(&[snap("agy", 50_000), snap("agy:inst:work", 83_000)], 2006);
        assert_eq!(due, vec![("antigravity", SMART_QUOTA_TIER_A_COOLDOWN_SECS)]);

        // 映射辅助函数覆盖校验
        assert_eq!(seat_id_to_smart_quota_platform("chatgpt-desktop"), Some("codex"));
        assert_eq!(seat_id_to_smart_quota_platform("vscode-copilot:inst:1"), Some("copilot"));
        assert_eq!(seat_id_to_smart_quota_platform("gemini-desktop"), None);
        assert_eq!(smart_quota_min_cooldown_secs("antigravity"), 30);
        assert_eq!(smart_quota_min_cooldown_secs("claude"), 60);
    }
}
