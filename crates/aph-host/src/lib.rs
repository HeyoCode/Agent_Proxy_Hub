//! Agent Proxy Hub 本地控制面服务（Axum 0.8 + WebSocket + REST API + 后台守护协调器）。

pub mod accounts_api;
pub mod coordinator;
pub mod multi_accounts_api;
pub mod requests;
pub mod server;

pub use coordinator::{build_cli_snippets, build_effective_seats, HubCoordinator, HubHostOptions};
pub use server::{
    bind_exclusive_loopback, build_router, open_url_in_default_browser, resolve_wwwroot,
    start_hub_server, RunningHubServer,
};
