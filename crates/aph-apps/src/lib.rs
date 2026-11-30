//! Agent Proxy Hub 22 款 AI 应用接管与多开实例隔离模块。

pub mod instances;
pub mod jsonc;
pub mod takeover;

pub use instances::{AppInstanceManager, INSTANCE_PORT_BASE};
pub use jsonc::{
    is_empty_json_object, parse_jsonc, strip_jsonc_to_valid_json, try_patch_object_in_place,
    try_restore_properties_in_place, BackupEntry,
};
pub use takeover::{
    build_effective_no_proxy, build_windows_interactive_shell_args, is_bundled_desktop_codex_path,
    resolve_chatgpt_desktop_executable, AppProxyTakeoverService,
};
