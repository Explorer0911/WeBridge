//! Separate, opt-in Gemini Web file gateway with built-in tunnels and OAuth 2.1.
pub(crate) mod commands;
pub(crate) mod config_and_state;
mod context;
pub(crate) mod gateway;
mod loopback;
mod tasks;
pub(crate) mod oauth;
pub(crate) mod tunnel;
#[cfg(test)]
mod tests;

use serde::Deserialize;

const CONFIG_FILE_NAME: &str = "webridge.json";
const OAUTH_STORE_FILE_NAME: &str = "gemini-web-oauth.json";
const WEB_SESSION_STORE: &str = "gemini-web-sessions.json";
const LOCAL_SESSION_STORE: &str = "webridge-local-sessions.json";
const DEEPSEEK_SESSION_STORE: &str = "webridge-deepseek-sessions.json";
const MAX_CONCURRENT_CONNS: usize = 16;
const MAX_LOG_ENTRIES: usize = 40;
const MAX_RECENT_FOLDERS: usize = 12;

#[allow(unused_imports)]
pub(crate) use commands::{
    auto_start_if_configured, gemini_web_cancel_preset_task, gemini_web_clear_logs,
    gemini_web_complete_onboarding, gemini_web_context_bundle, gemini_web_context_save,
    gemini_web_context_summary, gemini_web_loopback_connection,
    gemini_web_oauth_create_static_client, gemini_web_oauth_decide, gemini_web_oauth_revoke,
    gemini_web_open_guide_link, gemini_web_open_url, gemini_web_remove_saved_folder,
    gemini_web_review, gemini_web_review_all, gemini_web_revert_change, gemini_web_save_folder,
    gemini_web_set_auto_start, gemini_web_set_folder, gemini_web_set_permission,
    gemini_web_set_presets, gemini_web_set_remember_folders, gemini_web_set_shell_auto_approve,
    gemini_web_set_shell_enabled, gemini_web_start, gemini_web_status, gemini_web_stop,
    gemini_web_tailscale_reset,
};
#[allow(unused_imports)]
pub(crate) use config_and_state::{
    BridgeChannel, CommandDetails, CommandLog, HttpReply, LogEntry, SavedWebBridgeConfig,
    StartConfig, Status, StatusProjection, WebBridgeState, default_deepseek_port,
    default_local_port, default_tailscale_hostname, default_true, gemini_web_choose_folder,
    gemini_web_load_config, handle_request, push_log, push_log_entry,
};
#[allow(unused_imports)]
pub(crate) use gateway::{
    FileChangeRecord, Gateway, LIMIT, PUBLIC_PATH, PermissionLevel, PresetCommand, Preview,
    RpcDispatch, validate_presets,
};
#[allow(unused_imports)]
pub(crate) use oauth::{
    ApprovedClientSummary, BuiltinOAuth, PendingOAuthPreview, StaticClientCredentials, now_unix_ms,
};
#[allow(unused_imports)]
pub(crate) use tunnel::{
    TailscaleEngine, TailscaleLaunch, TunnelHandle, TunnelMode, TunnelSnapshot,
};

#[derive(Deserialize)]
#[allow(dead_code)]
struct _KeepDeserialize(serde_json::Value);
