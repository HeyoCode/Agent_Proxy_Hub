//! Agent Proxy Hub 22 款 AI 应用接管、Antigravity 多账号管理与多开实例隔离模块。

pub mod agy_accounts;
pub mod instances;
pub mod jsonc;
pub mod takeover;

pub use agy_accounts::{
    build_antigravity_credential_payload, build_google_oauth_authorize_url,
    decode_base32_rfc4648, decode_jwt_aud_unverified, decode_jwt_email_unverified,
    discover_local_antigravity_oauth_candidates, exchange_google_auth_code,
    fetch_antigravity_plan_and_quota, fetch_google_userinfo, generate_totp_at, generate_totp_now,
    http_json_over_node, is_canonical_agy_quota_bucket_key, is_canonical_agy_quota_snapshot,
    normalize_totp_secret, parse_account_import_batch, parse_antigravity_credential_payload,
    parse_cloudcode_available_models, parse_cloudcode_load_assist, parse_cloudcode_quota_summary,
    parse_manual_oauth_callback,
    read_local_antigravity_credential, refresh_google_access_token,
    resolve_oauth_client_candidates, resolve_oauth_client_config,
    write_local_antigravity_credential, AntigravityTokenBundle, DiscoveredOAuthCandidates,
    GoogleUserInfo, OAuthClientConfig, OAuthError, OAuthTokenResponse, ParsedAccountImportItem,
    WINDOWS_CRED_MAX_BYTES,
};
pub use instances::{AppInstanceManager, INSTANCE_PORT_BASE};
pub use jsonc::{
    is_empty_json_object, parse_jsonc, strip_jsonc_to_valid_json, try_patch_object_in_place,
    try_restore_properties_in_place, BackupEntry,
};
pub use takeover::{
    build_effective_no_proxy, build_windows_interactive_shell_args, is_bundled_desktop_codex_path,
    resolve_chatgpt_desktop_executable, AppProxyTakeoverService,
};
