use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::VecDeque, fs, path::{Path, PathBuf}, sync::{Arc, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering}}, thread};
use tauri::{AppHandle, Emitter, Manager};
use super::gateway::{FileChangeRecord, Gateway, PermissionLevel, PresetCommand, Preview};
use super::oauth::{ApprovedClientSummary, BuiltinOAuth, PendingOAuthPreview};
use super::tunnel::{TailscaleEngine, TunnelHandle, TunnelMode, TunnelSnapshot};
use super::{CONFIG_FILE_NAME, MAX_LOG_ENTRIES, MAX_RECENT_FOLDERS, context, loopback, oauth};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum BridgeChannel {
    #[default]
    Web,
    Local,
    DeepSeek,
}

impl BridgeChannel {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Web => "Web 桥接",
            Self::Local => "AI Studio 本机直连",
            Self::DeepSeek => "DeepSeek Web 本机直连",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct SavedWebBridgeConfig {
    #[serde(default)]
    pub(crate) onboarding_completed: bool,
    pub(crate) folder: String,
    pub(crate) local_folder: Option<String>,
    pub(crate) local_permission_level: Option<PermissionLevel>,
    pub(crate) deepseek_folder: Option<String>,
    pub(crate) deepseek_permission_level: Option<PermissionLevel>,
    pub(crate) deepseek_auto_start: Option<bool>,
    pub(crate) local_auto_start: Option<bool>,
    #[serde(default)]
    pub(crate) recent_folders: Vec<String>,
    #[serde(default = "default_true")]
    pub(crate) remember_folders: bool,
    pub(crate) tunnel_mode: TunnelMode,
    pub(crate) tailscale_engine: TailscaleEngine,
    pub(crate) tailscale_hostname: String,
    pub(crate) permission_level: PermissionLevel,
    #[serde(default)]
    pub(crate) shell_auto_approve: bool,
    pub(crate) shell_enabled: bool,
    pub(crate) local_shell_enabled: Option<bool>,
    pub(crate) deepseek_shell_enabled: Option<bool>,
    #[serde(default)]
    pub(crate) local_shell_auto_approve: Option<bool>,
    pub(crate) deepseek_shell_auto_approve: Option<bool>,
    pub(crate) allow_list_files: bool,
    pub(crate) wake_on_approval: bool,
    #[serde(default)]
    pub(crate) auto_start: bool,
    #[serde(default)]
    pub(crate) preferred_port: Option<u16>,
    pub(crate) local_port: u16,
    #[serde(default = "default_deepseek_port")]
    pub(crate) deepseek_port: u16,
    #[serde(default)]
    pub(crate) deepseek_extension_origin: Option<String>,
    pub(crate) extension_origin: Option<String>,
    #[serde(default)]
    pub(crate) presets: Vec<PresetCommand>,
}

impl SavedWebBridgeConfig {
    pub(crate) fn migrate(&mut self) {
        self.local_folder.get_or_insert_with(|| self.folder.clone());
        self.local_permission_level.get_or_insert(self.permission_level);
        self.local_shell_enabled.get_or_insert(true);
        self.deepseek_shell_enabled.get_or_insert(true);
        self.normalize_shell_approval();
        if self.local_auto_start.is_none() {
            self.local_auto_start = Some(self.auto_start);
            if self.tunnel_mode == TunnelMode::Local {
                self.auto_start = false;
            }
        }
    }

    pub(crate) fn normalize_shell_approval(&mut self) {
        self.shell_auto_approve &= self.shell_enabled
            && self.permission_level == PermissionLevel::DirectReadWrite;
        self.local_shell_auto_approve = Some(
            self.local_shell_auto_approve.unwrap_or(false)
                && self.local_shell_enabled.unwrap_or(true)
                && self.local_permission_level.unwrap_or(self.permission_level) == PermissionLevel::DirectReadWrite,
        );
        self.deepseek_shell_auto_approve = Some(
            self.deepseek_shell_auto_approve.unwrap_or(false)
                && self.deepseek_shell_enabled.unwrap_or(true)
                && self.deepseek_permission_level.unwrap_or(self.permission_level) == PermissionLevel::DirectReadWrite,
        );
    }

    pub(crate) fn set_workspace(&mut self, channel: BridgeChannel, folder: &str) {
        let folder = folder.trim();
        match channel {
            BridgeChannel::Web => self.folder = folder.to_owned(),
            BridgeChannel::Local => self.local_folder = Some(folder.to_owned()),
            BridgeChannel::DeepSeek => self.deepseek_folder = Some(folder.to_owned()),
        }
        if self.remember_folders {
            record_recent_folder(self, folder);
        }
    }
}

impl Default for SavedWebBridgeConfig {
    fn default() -> Self {
        Self {
            onboarding_completed: false,
            folder: String::new(),
            local_folder: None,
            local_permission_level: None,
            deepseek_folder: None,
            deepseek_permission_level: None,
            deepseek_auto_start: None,
            local_auto_start: None,
            recent_folders: Vec::new(),
            remember_folders: true,
            tunnel_mode: TunnelMode::Tailscale,
            tailscale_engine: TailscaleEngine::Embedded,
            tailscale_hostname: default_tailscale_hostname(),
            permission_level: PermissionLevel::AutoRead,
            shell_auto_approve: false,
            shell_enabled: true,
            local_shell_enabled: None,
            deepseek_shell_enabled: None,
            local_shell_auto_approve: None,
            deepseek_shell_auto_approve: None,
            allow_list_files: true,
            wake_on_approval: true,
            auto_start: false,
            preferred_port: None,
            local_port: default_local_port(),
            deepseek_port: default_deepseek_port(),
            extension_origin: None,
            deepseek_extension_origin: None,
            presets: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StartConfig {
    pub(crate) folder: String,
    #[serde(default)]
    pub(crate) local_folder: Option<String>,
    #[serde(default)]
    pub(crate) deepseek_folder: Option<String>,
    #[serde(default)]
    pub(crate) deepseek_permission_level: Option<PermissionLevel>,
    #[serde(default)]
    pub(crate) deepseek_auto_start: Option<bool>,
    #[serde(default)]
    pub(crate) local_permission_level: Option<PermissionLevel>,
    #[serde(default)]
    pub(crate) local_auto_start: Option<bool>,
    #[serde(default)]
    pub(crate) tunnel_mode: TunnelMode,
    #[serde(default)]
    pub(crate) tailscale_engine: TailscaleEngine,
    #[serde(default = "default_tailscale_hostname")]
    pub(crate) tailscale_hostname: String,
    #[serde(default)]
    pub(crate) tailscale_auth_key: Option<String>,
    #[serde(default)]
    pub(crate) permission_level: PermissionLevel,
    #[serde(default)]
    pub(crate) shell_auto_approve: Option<bool>,
    pub(crate) shell_enabled: Option<bool>,
    pub(crate) local_shell_enabled: Option<bool>,
    pub(crate) deepseek_shell_enabled: Option<bool>,
    #[serde(default)]
    pub(crate) deepseek_shell_auto_approve: Option<bool>,
    pub(crate) local_shell_auto_approve: Option<bool>,
    #[serde(default = "default_true")]
    pub(crate) allow_list_files: bool,
    #[serde(default = "default_true")]
    pub(crate) wake_on_approval: bool,
    #[serde(default = "default_true")]
    pub(crate) remember_folders: bool,
    #[serde(default)]
    pub(crate) auto_start: bool,
    #[serde(default = "default_local_port")]
    pub(crate) local_port: u16,
    #[serde(default)]
    pub(crate) extension_origin: Option<String>,
    #[serde(default = "default_deepseek_port")]
    pub(crate) deepseek_port: u16,
    #[serde(default)]
    pub(crate) deepseek_extension_origin: Option<String>,
}

pub(crate) fn default_tailscale_hostname() -> String { "webridge".to_owned() }

pub(crate) fn default_local_port() -> u16 { 38450 }
pub(crate) fn default_deepseek_port() -> u16 { 38451 }

pub(crate) fn default_true() -> bool {
    true
}

impl StartConfig {
    pub(crate) fn apply_shared_settings(&self, saved: &mut SavedWebBridgeConfig) {
        saved.remember_folders = self.remember_folders;
        saved.allow_list_files = self.allow_list_files;
        saved.wake_on_approval = self.wake_on_approval;
    }

    pub(crate) fn from_saved(saved: &SavedWebBridgeConfig) -> Self {
        Self {
            folder: saved.folder.clone(),
            local_folder: saved.local_folder.clone(),
            local_permission_level: saved.local_permission_level,
            deepseek_folder: saved.deepseek_folder.clone(),
            deepseek_permission_level: saved.deepseek_permission_level,
            deepseek_auto_start: saved.deepseek_auto_start,
            local_auto_start: saved.local_auto_start,
            tunnel_mode: saved.tunnel_mode,
            tailscale_engine: saved.tailscale_engine,
            tailscale_hostname: saved.tailscale_hostname.clone(),
            tailscale_auth_key: None,
            permission_level: saved.permission_level,
            shell_auto_approve: Some(saved.shell_auto_approve),
            shell_enabled: Some(saved.shell_enabled),
            local_shell_enabled: saved.local_shell_enabled,
            deepseek_shell_enabled: saved.deepseek_shell_enabled,
            local_shell_auto_approve: saved.local_shell_auto_approve,
            deepseek_shell_auto_approve: saved.deepseek_shell_auto_approve,
            allow_list_files: saved.allow_list_files,
            wake_on_approval: saved.wake_on_approval,
            remember_folders: saved.remember_folders,
            auto_start: saved.auto_start,
            local_port: saved.local_port,
            extension_origin: saved.extension_origin.clone(),
            deepseek_port: saved.deepseek_port,
            deepseek_extension_origin: saved.deepseek_extension_origin.clone(),
        }
    }
}

#[path = "http_transport.rs"] mod http_transport; #[allow(unused_imports)] pub(crate) use http_transport::{     CommandDetails, CommandLog, HttpReply, LogEntry, dispatch_rpc, handle_request, host_authority,     host_matches, push_log, push_log_entry, split_request_target, };

pub(crate) struct ConnGuard(pub(crate) Arc<AtomicUsize>);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) enum Endpoint {
    Web {
        auth: BuiltinOAuth,
        tunnel: Arc<TunnelHandle>,
    },
    Local {
        access: loopback::Access,
    },
}

pub(crate) type Logs = Arc<Mutex<VecDeque<LogEntry>>>;

pub(crate) struct Running {
    pub(crate) gateway: Arc<Mutex<Gateway>>,
    pub(crate) endpoint: Arc<Endpoint>,
    pub(crate) listener_worker: Option<thread::JoinHandle<()>>,
    pub(crate) ready: Option<std::sync::mpsc::Sender<()>>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) port: u16,
    pub(crate) folder: String,
}

impl Running {
    pub(crate) fn web_endpoint(&self) -> Option<(&BuiltinOAuth, &TunnelHandle)> {
        match self.endpoint.as_ref() {
            Endpoint::Web { auth, tunnel } => Some((auth, tunnel)),
            Endpoint::Local { .. } => None,
        }
    }

    pub(crate) fn use_workspace(
        &mut self,
        workspace: context::Workspace,
        folder: String,
    ) -> Result<(), String> {
        if !self.folder.eq_ignore_ascii_case(&folder) {
            let mut gateway = self.gateway.lock().map_err(|_| "无法读取网关状态")?;
            gateway.set_workspace(workspace.fs);
            gateway.set_workspace_root(workspace.root);
        }
        self.folder = folder;
        Ok(())
    }

    pub(crate) fn activate(&mut self) {
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(());
        }
    }

    pub(crate) fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(gateway) = self.gateway.lock() {
            gateway.stop_tasks();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.request_stop();
        self.ready.take();
        if let Some(worker) = self.listener_worker.take() {
            let _ = worker.join();
        }
        if let Some((_, tunnel)) = self.web_endpoint() {
            tunnel.stop_now();
        }
    }
}

#[derive(Default)]
pub(crate) struct ChannelState {
    pub(crate) running: Option<Running>,
    pub(crate) logs: Logs,
}

impl ChannelState {
    pub(crate) fn active(&self) -> Option<&Running> {
        self.running
            .as_ref()
            .filter(|r| !r.stop.load(Ordering::Acquire))
    }

    pub(crate) fn require_active(&self) -> Result<&Running, String> {
        self.active().ok_or_else(|| "该通道未启动".into())
    }

    pub(crate) fn log_snapshot(&self) -> Result<Vec<LogEntry>, String> {
        Ok(self
            .logs
            .lock()
            .map_err(|_| "无法读取诊断日志")?
            .iter()
            .cloned()
            .collect())
    }
}

#[derive(Default)]
pub(crate) struct Channels {
    pub(crate) web: ChannelState,
    pub(crate) local: ChannelState,
    pub(crate) deepseek: ChannelState,
}

impl Channels {
    pub(crate) fn get(&self, channel: BridgeChannel) -> &ChannelState {
        match channel {
            BridgeChannel::Web => &self.web,
            BridgeChannel::Local => &self.local,
            BridgeChannel::DeepSeek => &self.deepseek,
        }
    }

    pub(crate) fn get_mut(&mut self, channel: BridgeChannel) -> &mut ChannelState {
        match channel {
            BridgeChannel::Web => &mut self.web,
            BridgeChannel::Local => &mut self.local,
            BridgeChannel::DeepSeek => &mut self.deepseek,
        }
    }

    pub(crate) fn stop(&mut self, channel: Option<BridgeChannel>) {
        let selected = [BridgeChannel::Web, BridgeChannel::Local, BridgeChannel::DeepSeek]
            .into_iter()
            .filter(|target| channel.is_none_or(|channel| *target == channel));
        for target in selected.clone() {
            if let Some(running) = &self.get(target).running {
                running.request_stop();
            }
        }
        for target in selected {
            let slot = self.get_mut(target);
            if slot.running.take().is_some() {
                push_log(&slot.logs, &format!("已停止{}", target.label()));
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct WebBridgeState(pub(crate) Mutex<Channels>);

impl WebBridgeState {
    pub(crate) fn stop_sync(&self) {
        if let Ok(mut channels) = self.0.lock() {
            channels.stop(None);
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub(crate) web_running: bool,
    pub(crate) local_running: bool,
    pub(crate) deepseek_running: bool,
    pub(crate) local_folder: String,
    pub(crate) deepseek_folder: String,
    pub(crate) local_permission_level: PermissionLevel,
    pub(crate) deepseek_permission_level: PermissionLevel,
    pub(crate) local_shell_auto_approve: bool,
    pub(crate) deepseek_shell_auto_approve: bool,
    pub(crate) local_auto_start: bool,
    pub(crate) deepseek_auto_start: bool,
    pub(crate) local_logs: Vec<LogEntry>,
    pub(crate) deepseek_logs: Vec<LogEntry>,
    pub(crate) local_recent_changes: Vec<FileChangeRecord>,
    pub(crate) deepseek_recent_changes: Vec<FileChangeRecord>,
    pub(crate) local_pending: Vec<Preview>,
    pub(crate) deepseek_pending: Vec<Preview>,
    pub(crate) local_preset_tasks: Vec<Value>,
    pub(crate) deepseek_preset_tasks: Vec<Value>,
    pub(crate) port: u16,
    pub(crate) folder: String,
    pub(crate) recent_folders: Vec<String>,
    pub(crate) remember_folders: bool,
    pub(crate) permission_level: PermissionLevel,
    pub(crate) shell_auto_approve: bool,
    pub(crate) shell_enabled: bool,
    pub(crate) local_shell_enabled: bool,
    pub(crate) deepseek_shell_enabled: bool,
    pub(crate) allow_list_files: bool,
    pub(crate) auto_start: bool,
    pub(crate) presets: Vec<PresetCommand>,
    pub(crate) tunnel: TunnelSnapshot,
    pub(crate) tailscale_engine: TailscaleEngine,
    pub(crate) mcp_url: Option<String>,
    pub(crate) local_mcp_url: Option<String>,
    pub(crate) deepseek_mcp_url: Option<String>,
    pub(crate) preset_tasks: Vec<Value>,
    #[serde(rename = "pendingOAuth")]
    pub(crate) pending_oauth: Vec<PendingOAuthPreview>,
    pub(crate) approved_clients: Vec<ApprovedClientSummary>,
    pub(crate) pending: Vec<Preview>,
    pub(crate) recent_changes: Vec<FileChangeRecord>,
    pub(crate) logs: Vec<LogEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatusProjection {
    pub(crate) bridge: Option<Status>,
    pub(crate) idle_logs: Vec<LogEntry>,
    pub(crate) local_idle_logs: Vec<LogEntry>,
    pub(crate) deepseek_idle_logs: Vec<LogEntry>,
}

pub(crate) fn config_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join(CONFIG_FILE_NAME))
        .map_err(|_| "无法定位应用数据目录".to_owned())
}

pub(crate) fn load_saved_config(path: &Path) -> SavedWebBridgeConfig {
    let mut saved: SavedWebBridgeConfig = fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    saved.migrate();
    saved
}

pub(crate) fn write_saved_config(path: &Path, config: &SavedWebBridgeConfig) -> Result<(), String> {
    let error = |e: &dyn std::fmt::Display| format!("无法保存网页桥接设置：{e}");
    let parent = path.parent().ok_or("无法定位网页桥接设置目录")?;
    fs::create_dir_all(parent).map_err(|e| error(&e))?;
    let bytes = serde_json::to_vec_pretty(config).map_err(|e| error(&e))?;
    let tmp = parent.join(format!("{CONFIG_FILE_NAME}.tmp.{}", std::process::id()));
    let result = fs::write(&tmp, &bytes).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| error(&e))
}

pub(crate) fn record_recent_folder(saved: &mut SavedWebBridgeConfig, folder: &str) {
    let normalized = folder.trim();
    if normalized.is_empty() {
        return;
    }
    saved
        .recent_folders
        .retain(|item| !item.eq_ignore_ascii_case(normalized));
    saved.recent_folders.insert(0, normalized.to_owned());
    saved.recent_folders.truncate(MAX_RECENT_FOLDERS);
}

pub(crate) fn remove_recent_folder(saved: &mut SavedWebBridgeConfig, folder: &str) {
    let normalized = folder.trim();
    saved
        .recent_folders
        .retain(|item| !item.eq_ignore_ascii_case(normalized));
}
pub(crate) fn notify_ui(app: Option<&AppHandle>, wake_window: bool) {
    let Some(handle) = app else {
        return;
    };
    let _ = handle.emit("gemini-web-changed", ());
    if wake_window {
        let _ = crate::tray::ensure_main_window(handle);
    }
}

#[tauri::command]
pub(crate) fn gemini_web_load_config(app: AppHandle) -> Result<SavedWebBridgeConfig, String> {
    let path = config_file_path(&app)?;
    Ok(load_saved_config(&path))
}

#[tauri::command]
pub(crate) async fn gemini_web_choose_folder() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(crate::commands::onboarding::pick_windows_workspace_folder)
        .await
        .map_err(|_| "无法打开文件夹选择器".to_string())?
        .map_err(|_| "无法选择文件夹".to_string())
}

