//! Agent Proxy Hub 核心领域模型、加密保险库、状态存储、WebDAV 同步、事件日志、维护与自动更新模块。

pub mod logger;
pub mod maintenance;
pub mod models;
pub mod store;
pub mod telemetry_models;
pub mod updater;
pub mod vault;
pub mod webdav;

pub use logger::{default_hub_home_dir, HubEventLogger, HubLogEntry};
pub use maintenance::{StorageCleanupResult, StorageMaintenanceService, StorageStatsDto};
pub use models::*;
pub use store::{create_default_document, create_default_seats, ensure_defaults, HubStateStore};
pub use telemetry_models::*;
pub use updater::{
    is_trusted_github_download_url, parse_expected_sha256, parse_release_json, AppUpdateService,
    ReleaseAssetCandidate, UpdateCheckReport, UpgradeProgressSnapshot,
};
pub use vault::{
    generate_random_hex_token, write_private_bytes_atomic, CredentialVault, VaultError,
    CIPHER_PREFIX,
};
pub use webdav::{
    is_safe_same_host_redirect, WebDavError, WebDavPullResult, WebDavPushResult, WebDavSyncService,
    WebDavTestResult,
};
