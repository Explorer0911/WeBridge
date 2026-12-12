pub mod app;
mod http_request;
pub mod control_plane;
pub mod credentials;
pub mod domain;
pub mod filesystem;
pub mod runtime;
pub(crate) mod security;
pub mod settings;
pub mod state;
pub mod tray;
pub mod workspace;
mod web_bridge;

pub const PRODUCT_NAME: &str = "WeBridge";

macro_rules! webridge_invoke_handler {
    ($($extra:path),* $(,)?) => {
        tauri::generate_handler![
            web_bridge::matrix::get_channel_matrix,
            web_bridge::matrix::focus_channel,
            web_bridge::matrix::set_channel_enabled,
            web_bridge::matrix::set_channels_batch,
            web_bridge::matrix::update_channel_config,
            web_bridge::matrix::update_channel_defaults,
            web_bridge::matrix::update_shared_settings,
            web_bridge::matrix::save_gpt_tunnel_credentials,
            web_bridge::config_and_state::gemini_web_choose_folder,
            web_bridge::commands::gemini_web_save_folder,
            web_bridge::commands::gemini_web_remove_saved_folder,
            web_bridge::commands::gemini_web_set_remember_folders,
            web_bridge::commands::gemini_web_set_presets,
            web_bridge::commands::gemini_web_clear_logs,
            web_bridge::commands::gemini_web_cancel_preset_task,
            web_bridge::commands::gemini_web_loopback_connection,
            web_bridge::commands::gemini_web_context_bundle,
            web_bridge::commands::gemini_web_context_summary,
            web_bridge::commands::gemini_web_context_save,
            web_bridge::commands::gemini_web_open_url,
            web_bridge::commands::gemini_web_open_guide_link,
            web_bridge::commands::gemini_web_complete_onboarding,
            web_bridge::commands::gemini_web_tailscale_reset,
            web_bridge::commands::gemini_web_review,
            web_bridge::commands::gemini_web_review_all,
            web_bridge::commands::gemini_web_revert_change,
            web_bridge::commands::gemini_web_oauth_decide,
            web_bridge::commands::gemini_web_oauth_revoke,
            web_bridge::commands::gemini_web_oauth_create_static_client,
            // Only the active four-channel IPC surface is registered.
            $($extra),*
        ]
    };
}

#[cfg(all(windows, feature = "runtime-bench"))]
pub mod d5_local_acceptance;

#[cfg(debug_assertions)]
pub struct FixedWindowE2eMetricsSink(std::sync::Mutex<std::sync::mpsc::Sender<String>>);

#[cfg(debug_assertions)]
impl FixedWindowE2eMetricsSink {
    pub fn new(sender: std::sync::mpsc::Sender<String>) -> Self {
        Self(std::sync::Mutex::new(sender))
    }
}

#[cfg(debug_assertions)]
#[tauri::command]
fn fixed_window_e2e_report(
    metrics: String,
    sink: tauri::State<'_, FixedWindowE2eMetricsSink>,
) -> Result<(), String> {
    sink.0
        .lock()
        .map_err(|_| "fixed-window E2E metrics sink poisoned".to_string())?
        .send(metrics)
        .map_err(|_| "fixed-window E2E metrics receiver closed".to_string())
}

#[cfg(debug_assertions)]
pub fn build_app() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default().manage(web_bridge::WebBridgeState::default()).invoke_handler(webridge_invoke_handler![fixed_window_e2e_report])
}

#[cfg(not(debug_assertions))]
pub fn build_app() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default().manage(web_bridge::WebBridgeState::default()).invoke_handler(webridge_invoke_handler![])
}

pub fn auto_start_web_bridge(app: &tauri::AppHandle) {
    web_bridge::auto_start_if_configured(app);
}

pub fn shutdown_web_bridge<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    use tauri::Manager;
    if let Some(state) = app.try_state::<web_bridge::WebBridgeState>() {
        state.stop_sync();
    }
}

/// Shut down active channels once, outside the UI event thread.
pub fn exit_webridge<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static EXITING: AtomicBool = AtomicBool::new(false);
    if EXITING.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        shutdown_web_bridge(&app);
        app.exit(0);
    });
}

pub fn run() {
    build_app()
        .run(tauri::generate_context!())
        .expect("WeBridge 启动失败");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_name_is_stable() {
        assert_eq!(PRODUCT_NAME, "WeBridge");
    }
}
