//! Agent Proxy Hub 本地控制面服务（Axum 0.8 + WebSocket + REST API + 后台守护协调器）。

pub mod account_export_api;
pub mod accounts_api;
pub mod coordinator;
pub mod multi_accounts_api;
pub mod requests;
pub mod server;
pub mod verify_browser;

pub use coordinator::{
    build_cli_snippets, build_effective_seats, seat_id_to_smart_quota_platform,
    smart_quota_min_cooldown_secs, HubCoordinator, HubHostOptions, SmartQuotaTrafficWatcher,
    SMART_QUOTA_MAX_CONTINUOUS_STREAM_SECS, SMART_QUOTA_MIN_RX_DELTA_BYTES,
    SMART_QUOTA_TIER_A_COOLDOWN_SECS, SMART_QUOTA_TIER_B_COOLDOWN_SECS,
    SMART_QUOTA_TRAILING_QUIET_SECS,
};
pub use server::{
    bind_exclusive_loopback, build_router, open_url_in_default_browser, resolve_wwwroot,
    resolve_wwwroot_with_context, start_hub_server, RunningHubServer,
};
