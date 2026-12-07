use serde::Deserialize;
use serde_json::Value;
use std::{fs, net::{Ipv4Addr, TcpListener}, path::{Path, PathBuf}, sync::{Arc, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering}}, thread, time::Duration};
use tauri::{AppHandle, Manager, State};
use crate::{credentials::SecretString, filesystem::service::FilesystemService, mcp::server::read_request};
use super::config_and_state::{BridgeChannel, CommandDetails, ConnGuard, Endpoint, HttpReply, Logs, Running, StartConfig, Status, StatusProjection, WebBridgeState, config_file_path, handle_request, load_saved_config, notify_ui, push_log, push_log_entry, record_recent_folder, remove_recent_folder, write_saved_config};
use super::gateway::{FileChangeRecord, Gateway, PUBLIC_PATH, PermissionLevel, Preview, validate_presets};
use super::oauth::{BuiltinOAuth, StaticClientCredentials};
use super::tunnel::{TailscaleEngine, TailscaleLaunch, TunnelHandle, TunnelMode, TunnelSnapshot};
use super::{CONFIG_FILE_NAME, DEEPSEEK_SESSION_STORE, LOCAL_SESSION_STORE, MAX_CONCURRENT_CONNS, OAUTH_STORE_FILE_NAME, WEB_SESSION_STORE, context, loopback, tunnel};

mod startup;
pub(crate) use startup::auto_start_if_configured;
#[cfg(test)]
pub(crate) use startup::start_listener;
use startup::start_bridge_inner;


#[tauri::command]
pub(crate) fn gemini_web_start(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    config: StartConfig,
    channel: Option<BridgeChannel>,
) -> Result<u16, String> {
    start_bridge_inner(&app, &state, config, channel)
}

fn tailscale_state_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_local_data_dir().map(|dir| dir.join(tunnel::NODE_STATE_DIRECTORY))
        .map_err(|_| "无法定位内置 Tailscale 状态目录".to_owned())
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum GuideLink {
    #[serde(alias = "geminiDevMode")]
    GeminiConnectors,
    TailscaleDnsConsole,
    GoogleStudio,
    Deepseek,
}

impl GuideLink {
    fn url(self) -> &'static str {
        match self {
            Self::GeminiConnectors => "https://gemini.google.com/customize/connectors",
            Self::TailscaleDnsConsole => "https://login.tailscale.com/admin/dns",
            Self::GoogleStudio => "https://aistudio.google.com",
            Self::Deepseek => "https://chat.deepseek.com",
        }
    }
}

fn open_external_url(url: &str) -> Result<(), String> {
    use std::{os::windows::ffi::OsStrExt, ptr::null};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let operation: Vec<u16> = std::ffi::OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let target: Vec<u16> = std::ffi::OsStr::new(url).encode_wide().chain(Some(0)).collect();
    let status = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            1,
        )
    };
    if status as isize <= 32 {
        return Err("无法打开系统浏览器".into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn gemini_web_open_url(state: State<'_, WebBridgeState>, url: String) -> Result<(), String> {
    if !tunnel::is_login_url(&url) {
        return Err("只允许打开 Tailscale 登录地址".into());
    }
    let running = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let active = running.web.active().and_then(Running::web_endpoint)
        .and_then(|(_, tunnel)| tunnel.snapshot().auth_url);
    if active.as_deref() != Some(url.as_str()) {
        return Err("Tailscale 登录地址已失效，请查看当前连接状态".into());
    }
    drop(running);
    open_external_url(&url)
}

#[tauri::command]
pub(crate) fn gemini_web_open_guide_link(target: GuideLink) -> Result<(), String> {
    open_external_url(target.url())
}

#[tauri::command]
pub(crate) fn gemini_web_complete_onboarding(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
) -> Result<(), String> {
    let _channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let cfg_path = config_file_path(&app)?;
    let mut saved = load_saved_config(&cfg_path);
    saved.onboarding_completed = true;
    write_saved_config(&cfg_path, &saved)?;
    notify_ui(Some(&app), false);
    Ok(())
}

#[tauri::command]
pub(crate) fn gemini_web_tailscale_reset(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
) -> Result<bool, String> {
    let running = state.0.lock().map_err(|_| "无法读取服务状态")?;
    if running.web.active().is_some() {
        return Err("请先停止网页桥接再重置 Tailscale 登录".into());
    }
    let path = tailscale_state_path(&app)?;
    if !tunnel::validate_state_directory(&path)? {
        return Ok(false);
    }
    let parent = path.parent().ok_or("无法定位 Tailscale 状态目录")?;
    let canonical_parent = parent.canonicalize().map_err(|_| "无法定位 Tailscale 状态目录")?;
    if path.canonicalize().ok().as_deref().and_then(Path::parent) != Some(canonical_parent.as_path()) {
        return Err("Tailscale 状态目录超出应用目录".into());
    }
    let retired = canonical_parent.join(crate::security::random_prefixed_id("tsnet-reset-"));
    fs::rename(&path, &retired).map_err(|error| format!("无法重置 Tailscale 登录：{error}"))?;
    fs::remove_dir_all(&retired).map_err(|error| format!("旧节点身份已停用，但移除旧状态失败：{error}"))?;
    Ok(true)
}

#[tauri::command]
pub(crate) async fn gemini_web_stop(
    app: AppHandle,
    channel: Option<BridgeChannel>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<WebBridgeState>();
        let mut channels = state.0.lock().map_err(|_| "无法读取服务状态".to_owned())?;
        channels.stop(channel);
        drop(channels);
        notify_ui(Some(&app), false);
        Ok(())
    })
    .await
    .map_err(|_| "停止桥接任务未完成".to_owned())?
}

fn context_workspace(
    state: &WebBridgeState,
    folder: &str,
    channel: Option<BridgeChannel>,
) -> Result<context::Workspace, String> {
    let folder = folder.trim();
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let matches_folder = |r: &&Running| r.folder.eq_ignore_ascii_case(folder);
    let running = match channel {
        Some(channel) => channels.get(channel).active(),
        None => channels
            .local
            .active()
            .filter(matches_folder)
            .or_else(|| channels.web.active().filter(matches_folder)),
    };
    if let Some(r) = running {
        if !matches_folder(&r) {
            return Err("工作目录已切换，请重新选择导出范围".into());
        }
        let gateway = r.gateway.lock().map_err(|_| "无法读取工作目录")?;
        let mut workspace = gateway.context_workspace().ok_or("无法读取工作目录")?;
        workspace.bridge_stopped = Some(Arc::clone(&r.stop));
        return Ok(workspace);
    }
    if channel.is_none() && (channels.local.active().is_some() || channels.deepseek.active().is_some() || channels.web.active().is_some()) {
        return Err("工作目录已切换，请重新选择导出范围".into());
    }
    drop(channels);
    open_workspace(folder)
}

pub(crate) fn open_workspace(folder: &str) -> Result<context::Workspace, String> {
    if folder.is_empty() {
        return Err("请先选择工作目录".into());
    }
    let authority = crate::workspace::WorkspaceResolver::active_workspace(Path::new(folder))
        .map_err(|_| "请选择一个有效的本地工作目录")?;
    let root = authority
        .canonical_root()
        .map(Path::to_path_buf)
        .ok_or("无法读取工作目录")?;
    let fs = FilesystemService::from_authority(authority).map_err(|_| "无法读取工作目录")?;
    Ok(context::Workspace {
        fs,
        root,
        preset_names: Vec::new(),
        cancelled: Arc::new(AtomicBool::new(false)),
        bridge_stopped: None,
    })
}

#[tauri::command]
pub(crate) async fn gemini_web_context_bundle(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    folder: String,
    options: context::Options,
    channel: Option<BridgeChannel>,
) -> Result<context::Bundle, String> {
    let mut workspace = context_workspace(&state, &folder, channel)?;
    if workspace.preset_names.is_empty() {
        let saved = load_saved_config(&config_file_path(&app)?);
        workspace.preset_names = saved.presets.into_iter().map(|preset| preset.name).collect();
    }
    tauri::async_runtime::spawn_blocking(move || workspace.bundle(options))
        .await.map_err(|_| "打包任务未完成".to_owned())?
}

#[tauri::command]
pub(crate) async fn gemini_web_context_summary(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    folder: String,
    channel: Option<BridgeChannel>,
) -> Result<String, String> {
    let mut workspace = context_workspace(&state, &folder, channel)?;
    if workspace.preset_names.is_empty() {
        let saved = load_saved_config(&config_file_path(&app)?);
        workspace.preset_names = saved.presets.into_iter().map(|preset| preset.name).collect();
    }
    tauri::async_runtime::spawn_blocking(move || workspace.summary())
        .await.map_err(|_| "无法读取工作区速览".to_owned())
}

#[tauri::command]
pub(crate) async fn gemini_web_context_save(app: AppHandle, markdown: String) -> Result<bool, String> {
    let owner = app.get_webview_window(crate::tray::MAIN_WINDOW_LABEL)
        .and_then(|window| window.hwnd().ok()).map_or(0, |hwnd| hwnd.0 as usize);
    tauri::async_runtime::spawn_blocking(move || context::save_markdown(&markdown, owner))
        .await.map_err(|_| "保存任务未完成".to_owned())?
}

#[tauri::command]
pub(crate) fn gemini_web_loopback_connection(
    state: State<'_, WebBridgeState>,
    channel: Option<BridgeChannel>,
) -> Result<loopback::Connection, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let target = channel.unwrap_or(BridgeChannel::Local);
    let r = channels.get(target).require_active()?;
    let Endpoint::Local { access } = r.endpoint.as_ref() else {
        return Err(format!("{}未动动", target.label()));
    };
    Ok(match target {
        BridgeChannel::DeepSeek => access.deepseek_connection(r.port),
        _ => access.connection(r.port),
    })
}

#[tauri::command]
pub(crate) fn gemini_web_cancel_preset_task(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    task_id: String,
    channel: Option<BridgeChannel>,
) -> Result<(), String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let r = channels.get(channel.unwrap_or_default()).require_active()?;
    r.gateway
        .lock()
        .map_err(|_| "无法读取任务状态")?
        .preset_tasks
        .cancel_local(&task_id)?;
    drop(channels);
    notify_ui(Some(&app), false);
    Ok(())
}

#[tauri::command]
pub(crate) fn gemini_web_clear_logs(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    channel: Option<BridgeChannel>,
) -> Result<(), String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    channels
        .get(channel.unwrap_or_default())
        .logs
        .lock()
        .map_err(|_| "无法清空诊断日志")?
        .clear();
    drop(channels);
    notify_ui(Some(&app), false);
    Ok(())
}

#[derive(Default)]
pub(crate) struct GatewayActivity {
    pub(crate) pending: Vec<Preview>,
    pub(crate) recent_changes: Vec<FileChangeRecord>,
    pub(crate) preset_tasks: Vec<Value>,
}

pub(crate) fn gateway_activity(running: Option<&Running>) -> Result<GatewayActivity, String> {
    let Some(running) = running else {
        return Ok(GatewayActivity::default());
    };
    let mut gateway = running.gateway.lock().map_err(|_| "无法读取审批状态")?;
    gateway.expire();
    Ok(GatewayActivity {
        pending: gateway
            .tickets
            .values()
            .filter(|ticket| ticket.result.is_none())
            .map(|ticket| ticket.preview.clone())
            .collect(),
        recent_changes: gateway.changes.iter().cloned().collect(),
        preset_tasks: gateway.preset_tasks.summaries(),
    })
}

#[tauri::command]
pub(crate) fn gemini_web_status(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
) -> Result<StatusProjection, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let logs = channels.web.log_snapshot()?;
    let local_logs = channels.local.log_snapshot()?;
    let deepseek_logs = channels.deepseek.log_snapshot()?;
    let (web, local, deepseek) = (channels.web.active(), channels.local.active(), channels.deepseek.active());
    if web.is_none() && local.is_none() && deepseek.is_none() {
        return Ok(StatusProjection {
            bridge: None,
            idle_logs: logs,
            local_idle_logs: local_logs,
            deepseek_idle_logs: deepseek_logs,
        });
    }
    let saved = load_saved_config(&config_file_path(&app)?);
    let web_activity = gateway_activity(web)?;
    let local_activity = gateway_activity(local)?;
    let _deepseek_activity = gateway_activity(deepseek)?;
    let (tunnel, pending_oauth, approved_clients) = match web.and_then(Running::web_endpoint) {
        Some((auth, tunnel)) => {
            let (pending, approved) = auth.snapshot();
            (tunnel.snapshot(), pending, approved)
        }
        None => (TunnelSnapshot::local(), Vec::new(), Vec::new()),
    };
    let local_mcp_url = local.map(|r| format!("http://127.0.0.1:{}{PUBLIC_PATH}", r.port));
    let deepseek_mcp_url = deepseek.map(|r| format!("http://127.0.0.1:{}/deepseek{PUBLIC_PATH}", r.port));
    let mcp_url = match web {
        Some(_) if tunnel.state == "ready" => tunnel
            .public_base_url
            .as_ref()
            .map(|base| format!("{base}{PUBLIC_PATH}")),
        Some(_) => None,
        None => local_mcp_url.clone(),
    };
    let bridge = Status {
        web_running: web.is_some(),
        local_running: local.is_some(),
        deepseek_running: deepseek.is_some(),
        port: web.or(local).or(deepseek).map_or(0, |r| r.port),
        folder: saved.folder,
        local_folder: saved.local_folder.unwrap_or_default(),
        deepseek_folder: saved.deepseek_folder.unwrap_or_default(),
        recent_folders: saved.recent_folders,
        remember_folders: saved.remember_folders,
        permission_level: saved.permission_level,
        shell_enabled: saved.shell_enabled,
        shell_auto_approve: saved.shell_auto_approve,
        local_permission_level: saved.local_permission_level.unwrap_or_default(),
        deepseek_permission_level: saved.deepseek_permission_level.unwrap_or_default(),
        local_shell_enabled: saved.local_shell_enabled.unwrap_or(true),
        deepseek_shell_enabled: saved.deepseek_shell_enabled.unwrap_or(true),
        local_shell_auto_approve: saved.local_shell_auto_approve.unwrap_or(false),
        deepseek_shell_auto_approve: saved.deepseek_shell_auto_approve.unwrap_or(false),
        allow_list_files: saved.allow_list_files,
        auto_start: saved.auto_start,
        local_auto_start: saved.local_auto_start.unwrap_or(false),
        deepseek_auto_start: saved.deepseek_auto_start.unwrap_or(false),
        presets: saved.presets,
        tunnel,
        tailscale_engine: saved.tailscale_engine,
        mcp_url,
        local_mcp_url,
        deepseek_mcp_url,
        pending_oauth,
        approved_clients,
        preset_tasks: web_activity.preset_tasks,
        pending: web_activity.pending,
        recent_changes: web_activity.recent_changes,
        logs,
        local_preset_tasks: local_activity.preset_tasks,
        deepseek_preset_tasks: _deepseek_activity.preset_tasks,
        local_pending: local_activity.pending,
        deepseek_pending: _deepseek_activity.pending,
        local_recent_changes: local_activity.recent_changes,
        deepseek_recent_changes: _deepseek_activity.recent_changes,
        local_logs,
        deepseek_logs,
    };
    Ok(StatusProjection {
        bridge: Some(bridge),
        idle_logs: Vec::new(),
        local_idle_logs: Vec::new(),
        deepseek_idle_logs: Vec::new(),
    })
}


#[tauri::command]
pub(crate) fn gemini_web_set_folder(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    folder: String,
    channel: Option<BridgeChannel>,
) -> Result<String, String> {
    let folder = folder.trim();
    let workspace = open_workspace(folder)?;
    let mut channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let channel = channel.unwrap_or_default();
    let slot = channels.get_mut(channel);
    let cfg_path = config_file_path(&app)?;
    let mut saved = load_saved_config(&cfg_path);
    saved.set_workspace(channel, folder);
    write_saved_config(&cfg_path, &saved)?;
    if let Some(running) = slot
        .running
        .as_mut()
        .filter(|r| !r.stop.load(Ordering::Acquire))
    {
        if !running.folder.eq_ignore_ascii_case(folder) {
            push_log(
                &slot.logs,
                &format!("已切换工作目录（已清空旧目录待审与撤销记录）: {folder}"),
            );
        }
        running.use_workspace(workspace, folder.to_owned())?;
    }
    notify_ui(Some(&app), false);
    Ok(format!("当前工作目录: {folder}"))
}

#[tauri::command]
pub(crate) fn gemini_web_save_folder(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    folder: String,
) -> Result<Vec<String>, String> {
    let trimmed = folder.trim().to_owned();
    if trimmed.is_empty() {
        return Err("请选择一个有效的本地工作目录".into());
    }
    let _ = crate::workspace::WorkspaceResolver::active_workspace(Path::new(&trimmed))
        .map_err(|_| "请选择一个有效的本地工作目录")?;

    let _channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let cfg_path = config_file_path(&app)?;
    let mut saved = load_saved_config(&cfg_path);
    record_recent_folder(&mut saved, &trimmed);
    write_saved_config(&cfg_path, &saved)?;
    let saved_list = saved.recent_folders;
    notify_ui(Some(&app), false);
    Ok(saved_list)
}

#[tauri::command]
pub(crate) fn gemini_web_remove_saved_folder(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    folder: String,
) -> Result<Vec<String>, String> {
    let trimmed = folder.trim().to_owned();
    let _channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let cfg_path = config_file_path(&app)?;
    let mut saved = load_saved_config(&cfg_path);
    remove_recent_folder(&mut saved, &trimmed);
    write_saved_config(&cfg_path, &saved)?;
    let saved_list = saved.recent_folders;
    notify_ui(Some(&app), false);
    Ok(saved_list)
}

#[tauri::command]
pub(crate) fn gemini_web_set_remember_folders(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    enabled: bool,
) -> Result<String, String> {
    let _channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let cfg_path = config_file_path(&app)?;
    let mut saved = load_saved_config(&cfg_path);
    saved.remember_folders = enabled;
    write_saved_config(&cfg_path, &saved)?;
    notify_ui(Some(&app), false);
    Ok(if enabled {
        "已开动工作目录自动记忆".into()
    } else {
        "已关闭工作目录自动记忆".into()
    })
}


mod policy_and_reviews;
#[tauri::command] pub(crate) fn gemini_web_set_permission(app: AppHandle, state: State<'_, WebBridgeState>, permission_level: PermissionLevel, channel: Option<BridgeChannel>) -> Result<String, String> { policy_and_reviews::set_permission_inner(&app, state.inner(), permission_level, channel) }
#[tauri::command] pub(crate) fn gemini_web_set_shell_enabled(app: AppHandle, state: State<'_, WebBridgeState>, enabled: bool, channel: Option<BridgeChannel>) -> Result<String, String> { policy_and_reviews::set_shell_enabled_inner(&app, state.inner(), enabled, channel) }
#[tauri::command] pub(crate) fn gemini_web_set_shell_auto_approve(app: AppHandle, state: State<'_, WebBridgeState>, enabled: bool, channel: Option<BridgeChannel>) -> Result<String, String> { policy_and_reviews::set_shell_auto_approve_inner(&app, state.inner(), enabled, channel) }
#[tauri::command] pub(crate) fn gemini_web_set_auto_start(app: AppHandle, state: State<'_, WebBridgeState>, enabled: bool, channel: Option<BridgeChannel>) -> Result<String, String> { policy_and_reviews::set_auto_start_inner(&app, state.inner(), enabled, channel) }
#[tauri::command] pub(crate) fn gemini_web_set_presets(app: AppHandle, state: State<'_, WebBridgeState>, presets: Vec<super::gateway::PresetCommand>) -> Result<String, String> { policy_and_reviews::set_presets_inner(&app, state.inner(), presets) }
#[tauri::command] pub(crate) fn gemini_web_review_all(app: AppHandle, state: State<'_, WebBridgeState>, approve: bool, channel: Option<BridgeChannel>) -> Result<String, String> { policy_and_reviews::review_all_inner(&app, state.inner(), approve, channel) }
#[tauri::command] pub(crate) fn gemini_web_revert_change(app: AppHandle, state: State<'_, WebBridgeState>, id: String, channel: Option<BridgeChannel>) -> Result<String, String> { policy_and_reviews::revert_change_inner(&app, state.inner(), id, channel) }
#[tauri::command] pub(crate) fn gemini_web_review(app: AppHandle, state: State<'_, WebBridgeState>, id: String, approve: bool, channel: Option<BridgeChannel>) -> Result<String, String> { policy_and_reviews::review_inner(&app, state.inner(), id, approve, channel) }
#[tauri::command] pub(crate) fn gemini_web_oauth_decide(app: AppHandle, state: State<'_, WebBridgeState>, req_id: String, approve: bool) -> Result<String, String> { policy_and_reviews::oauth_decide_inner(&app, state.inner(), req_id, approve) }
#[tauri::command] pub(crate) fn gemini_web_oauth_revoke(app: AppHandle, state: State<'_, WebBridgeState>, client_id: Option<String>) -> Result<String, String> { policy_and_reviews::oauth_revoke_inner(&app, state.inner(), client_id) }
#[tauri::command] pub(crate) fn gemini_web_oauth_create_static_client(app: AppHandle, state: State<'_, WebBridgeState>, name: String, redirect_uri: String) -> Result<StaticClientCredentials, String> { policy_and_reviews::oauth_create_static_client_inner(&app, state.inner(), name, redirect_uri) }
