//! Agent Proxy Hub 23 款 AI 应用接管、Antigravity 多账号管理与多开实例隔离模块。

pub mod account_export;
pub mod agy_accounts;
pub mod clash_bridge;
pub mod instances;
pub mod jsonc;
pub mod multi_accounts;
pub mod phase2_accounts;
pub mod phase3_accounts;
pub mod phase4_accounts;
pub mod takeover;

pub use account_export::{
    build_safe_export_filename, decrypt_accounts_aphbak, encrypt_accounts_aphbak, escape_csv_cell,
    export_accounts_bundle, extra_secrets_map_to_json, is_aph_accounts_bundle,
    is_encrypted_accounts_aphbak, is_safe_export_filename, mask_email_for_redacted,
    mask_secret_preview_value, normalize_txt_delimiter, parse_aph_accounts_bundle,
    parse_external_accounts_bundle, platform_requires_access_token, AccountExportFormat,
    AccountExportOptions,
    AccountExportSecretLevel, CrossPlatformBundleItem, EncryptedAccountsEnvelope,
    ExportedAccountRecord, ExportedAccountsBundle, RenderedAccountExport,
    ACCOUNT_EXPORT_ENCRYPTED_FORMAT, ACCOUNT_EXPORT_JSON_FORMAT,
};
pub use agy_accounts::{
    build_antigravity_credential_payload, build_antigravity_credential_payload_ext,
    build_gemini_cli_oauth_authorize_url, build_google_oauth_authorize_url, decode_base32_rfc4648,
    decode_jwt_aud_unverified, decode_jwt_email_unverified,
    discover_local_antigravity_oauth_candidates, discover_local_gemini_cli_oauth_candidates,
    exchange_google_auth_code, fetch_antigravity_plan_and_quota, fetch_google_userinfo,
    format_macos_security_add_password_stdin, generate_totp_at, generate_totp_now,
    http_json_over_node, is_canonical_agy_quota_bucket_key, is_canonical_agy_quota_snapshot,
    normalize_totp_secret, parse_account_import_batch, parse_antigravity_credential_payload,
    parse_cloudcode_available_models, parse_cloudcode_error_outcome, parse_cloudcode_load_assist,
    parse_cloudcode_load_assist_ineligible, parse_cloudcode_load_assist_onboarding_candidate,
    parse_cloudcode_quota_summary, parse_manual_oauth_callback,
    prioritize_oauth_candidates_by_client_id, probe_antigravity_cloudcode_state,
    probe_antigravity_cloudcode_state_with_endpoints, read_local_antigravity_credential,
    refresh_google_access_token, resolve_gemini_cli_oauth_client_candidates,
    resolve_oauth_client_candidates, resolve_oauth_client_config, sanitize_google_validation_url,
    write_local_antigravity_credential, AgyCloudCodeProbeOutcome, AntigravityTokenBundle,
    DiscoveredOAuthCandidates, GoogleUserInfo, OAuthClientConfig, OAuthError, OAuthTokenResponse,
    ParsedAccountImportItem, DEFAULT_GOOGLE_VERIFY_URL, GEMINI_CLI_OAUTH_SCOPES,
    GEMINI_CLI_OFFICIAL_OAUTH_CLIENT_ID_PREFIX, WINDOWS_CRED_MAX_BYTES,
};
pub use instances::{AppInstanceManager, INSTANCE_PORT_BASE};
pub use jsonc::{
    is_empty_json_object, parse_jsonc, strip_jsonc_to_valid_json, try_patch_object_in_place,
    try_restore_properties_in_place, BackupEntry,
};
pub use multi_accounts::{
    build_claude_oauth_authorize_url, build_codex_oauth_authorize_url, decode_jwt_payload_unverified,
    exchange_claude_auth_code, exchange_codex_auth_code, extract_codex_jwt_claims,
    fetch_claude_plan_and_quota, fetch_claude_plan_and_quota_checked, fetch_codex_plan_and_quota,
    fetch_codex_plan_and_quota_checked, generate_pkce_pair, is_local_or_private_api_base_url,
    list_phase1_platform_capabilities, normalize_platform_id, parse_claude_usage_quota_snapshot,
    parse_codex_wham_quota_snapshot, parse_platform_import_batch, platform_display_name,
    platform_primary_seat_id, poll_codex_device_auth, prepare_isolated_gemini_cli_home,
    probe_api_key_endpoint, read_local_claude_credential, read_local_codex_credential,
    read_local_gemini_cli_credential, refresh_claude_access_token, refresh_codex_access_token,
    start_codex_device_auth, validate_custom_api_base_url, write_local_claude_credential,
    write_local_codex_credential, write_local_gemini_cli_credential, ApiKeyProbeOutcome,
    CodexDeviceAuthStart, CodexDevicePollOutcome, LocalPlatformCredential, PlatformCapabilitiesDto,
    PlatformImportItem, CODEX_DEVICE_REDIRECT_URI, CODEX_OAUTH_CALLBACK_PORT, PHASE1_PLATFORMS,
    PLATFORM_ANTIGRAVITY, PLATFORM_CLAUDE, PLATFORM_CODEBUDDY, PLATFORM_CODEX, PLATFORM_COPILOT,
    PLATFORM_CURSOR, PLATFORM_GEMINI_CLI, PLATFORM_KIRO, PLATFORM_TRAE, PLATFORM_WINDSURF,
    PLATFORM_ZED,
};
pub use phase2_accounts::{
    fetch_copilot_user_and_quota, fetch_cursor_plan_and_quota, fetch_kiro_plan_and_quota,
    generate_uuid_v4, is_valid_kiro_client_id_hash, normalize_kiro_region,
    parse_copilot_internal_user_quota, parse_cursor_dashboard_quota,
    parse_cursor_legacy_usage_quota, parse_kiro_usage_limits_json, poll_copilot_device_auth,
    poll_cursor_deep_control_login, poll_kiro_oidc_device_token, prepare_isolated_vscode_profile,
    read_local_copilot_credential, read_local_cursor_credential, read_local_kiro_credential,
    refresh_kiro_access_token, register_kiro_oidc_client, resolve_cursor_vscdb_path,
    sha1_hex_lower, start_copilot_device_auth, start_cursor_deep_control_login,
    start_kiro_oidc_device_auth, write_local_copilot_credential, write_local_cursor_credential,
    write_local_kiro_credential, CopilotDeviceCodeStart, CopilotDevicePollOutcome,
    CopilotUserAndQuota, CursorDeepControlStart, CursorPollOutcome, KiroDevicePollOutcome,
    KiroOidcClientRegistration, KiroOidcDeviceAuthStart, KiroQuotaParseResult,
    COPILOT_DEVICE_CLIENT_ID, CURSOR_STALE_AUTH_KEYS, KIRO_BUILDER_ID_START_URL,
    KIRO_DEFAULT_REGION,
};
pub use phase3_accounts::{
    build_windsurf_oauth_authorize_url, build_zed_native_signin_url, decrypt_zed_access_token,
    exchange_trae_oauth_code_over_node, fetch_codebuddy_user_and_quota, fetch_trae_user_and_quota,
    fetch_windsurf_plan_and_quota, fetch_zed_user_and_quota, generate_zed_rsa_keypair,
    is_allowed_https_host_suffix, normalize_codebuddy_region, normalize_trae_region,
    parse_codebuddy_quota_snapshot, parse_trae_quota_snapshot, parse_windsurf_oauth_callback,
    parse_windsurf_quota_snapshot, parse_zed_oauth_callback, parse_zed_user_and_quota,
    poll_codebuddy_state_token, read_local_codebuddy_credential, read_local_trae_credential,
    read_local_windsurf_credential, read_local_zed_credential, refresh_codebuddy_access_token,
    register_windsurf_user_over_node, resolve_codebuddy_cli_auth_path, resolve_codebuddy_origin,
    resolve_codebuddy_vscdb_path, resolve_trae_api_origin, resolve_trae_storage_path,
    resolve_windsurf_vscdb_path, start_codebuddy_state_login, start_trae_oauth_over_node,
    write_local_codebuddy_credential, write_local_trae_credential,
    write_local_windsurf_credential, write_local_zed_credential, CodeBuddyPollOutcome,
    CodeBuddyStateSession, CodeBuddyTokenBundle, TraeTokenBundle, WindsurfRegisteredUser,
    ZedRsaKeyPair, CODEBUDDY_ALLOWED_HOSTS, CODEBUDDY_CN_ORIGIN, CODEBUDDY_INTL_ORIGIN,
    TRAE_ALLOWED_HOSTS, TRAE_CN_API_ORIGIN, TRAE_INTL_API_ORIGIN, WINDSURF_ALLOWED_HOSTS,
    WINDSURF_DEFAULT_API_SERVER_URL, ZED_CLOUD_BASE_URL,
};
pub use phase4_accounts::{
    build_cli_profile_env_vars, capture_local_cli_env_credential, escape_pwsh_single_safe,
    find_cli_api_key_spec, is_generic_cli_api_key_platform, is_safe_env_var_name, mask_secret_tail,
    write_ephemeral_pwsh_env_script, CliApiKeyPlatformSpec, CLI_API_KEY_PLATFORMS,
    PLATFORM_DEEPSEEK_HARNESS, PLATFORM_GROK_BUILD, PLATFORM_HERMES, PLATFORM_KIMI_CODE,
    PLATFORM_MINIMAX_CODE, PLATFORM_OH_MY_PI, PLATFORM_OPENCLAW, PLATFORM_OPENCODE, PLATFORM_PI,
};
pub use takeover::{
    build_effective_no_proxy, build_gemini_chromium_container_args,
    build_windows_interactive_shell_args, is_bundled_desktop_codex_path,
    is_gemini_chromium_container_cmdline, resolve_chatgpt_desktop_executable,
    resolve_chromium_app_host_executable, resolve_gemini_desktop_executable,
    AppProxyTakeoverService,
};
pub use clash_bridge::{
    apply_clash_gemini_bridge, discover_clash_config_paths, enumerate_windows_mihomo_pipes,
    extract_bridged_port_from_script_js, extract_bridged_port_from_yaml,
    parse_macos_scutil_proxy, parse_windows_proxy_server_ports, patch_clash_runtime_yaml,
    patch_clash_script_js, probe_clash_environment, reload_mihomo_configs,
    restore_clash_gemini_bridge, sanitize_yaml_payload_for_endpoint, strip_clash_runtime_yaml,
    strip_clash_script_js,
    ClashBridgeOutcome, ClashConfigPaths, ClashControlEndpoint, ClashEnvironment,
    ClashProbeOverrides, GeminiRoutingMode, SystemProxyState, APH_GEMINI_PROXY_NAME,
    SCRIPT_BLOCK_END, SCRIPT_BLOCK_START, YAML_BLOCK_END, YAML_BLOCK_START,
};
