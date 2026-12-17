use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};
use std::{
    collections::VecDeque,
    fs,
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, SystemTime},
};
use super::gateway::{Gateway, PermissionLevel, PresetCommand};
use super::oauth::{BuiltinOAuth};
use super::tunnel::{TailscaleEngine, TunnelMode};
use super::{CONFIG_FILE_NAME, MAX_LOG_ENTRIES, MAX_RECENT_FOLDERS, context, loopback, oauth};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum BridgeChannel {
    #[default]
    #[serde(rename = "gemini_web", alias = "web")]
    Web,
    #[serde(rename = "google_studio", alias = "local")]
    Local,
    #[serde(rename = "deepseek_web", alias = "deepSeek")]
    DeepSeek,
    #[serde(rename = "gpt_chat", alias = "gptChat")]
    GptChat,
}

impl BridgeChannel {
    pub(crate) const ALL: [Self; 4] = [Self::Web, Self::Local, Self::DeepSeek, Self::GptChat];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Web => "Web 桥接",
            Self::Local => "AI Studio 本机直连",
            Self::DeepSeek => "DeepSeek Web 本机直连",
            Self::GptChat => "GPT Chat 本机桥接",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
struct LegacySavedConfig {
    #[serde(rename = "focused_channel")]
    pub(crate) focused_channel: BridgeChannel,
    pub(crate) channels: std::collections::BTreeMap<BridgeChannel, super::matrix::ChannelConfig>,
    #[serde(rename = "global_defaults")]
    pub(crate) global_defaults: super::matrix::GlobalDefaults,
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

impl LegacySavedConfig {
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


}

impl Default for LegacySavedConfig {
    fn default() -> Self {
        Self {
            focused_channel: BridgeChannel::default(),
            channels: Default::default(),
            global_defaults: Default::default(),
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

// Versioned disk model; one authoritative channel record per channel.
const CONFIG_SCHEMA_VERSION: u32 = 2;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedWebBridgeConfig {
    schema_version: u32,
    pub(crate) focused_channel: BridgeChannel,
    pub(crate) channels: std::collections::BTreeMap<BridgeChannel, super::matrix::ChannelConfig>,
    pub(crate) global_defaults: super::matrix::GlobalDefaults,
    pub(crate) onboarding_completed: bool,
    pub(crate) tunnel_mode: TunnelMode,
    pub(crate) tailscale_engine: TailscaleEngine,
    pub(crate) tailscale_hostname: String,
    pub(crate) allow_list_files: bool,
    pub(crate) wake_on_approval: bool,
    pub(crate) presets: Vec<PresetCommand>,
}

impl Default for SavedWebBridgeConfig {
    fn default() -> Self {
        let channels = BridgeChannel::ALL.into_iter().map(|id| (id, super::matrix::ChannelConfig::for_channel(id))).collect();
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            focused_channel: BridgeChannel::default(),
            channels,
            global_defaults: super::matrix::GlobalDefaults::default(),
            onboarding_completed: false,
            tunnel_mode: TunnelMode::Tailscale,
            tailscale_engine: TailscaleEngine::Embedded,
            tailscale_hostname: default_tailscale_hostname(),
            allow_list_files: true,
            wake_on_approval: true,
            presets: Vec::new(),
        }
    }
}

impl SavedWebBridgeConfig {
    pub(crate) fn channel_config(&self, id: BridgeChannel) -> super::matrix::ChannelConfig {
        self.channels.get(&id).expect("all channel configs initialized").clone()
    }
    pub(crate) fn channel_mut(&mut self, id: BridgeChannel) -> &mut super::matrix::ChannelConfig {
        self.channels.get_mut(&id).expect("all channel configs initialized")
    }
    pub(crate) fn replace_channel(&mut self, id: BridgeChannel, mut config: super::matrix::ChannelConfig) {
        config.normalize();
        self.channels.insert(id, config);
    }
    pub(crate) fn remember_folders(&self) -> bool {
        self.global_defaults.remember_folders.unwrap_or(true)
    }
    pub(crate) fn normalize(&mut self) {
        for id in BridgeChannel::ALL {
            self.channels.entry(id).or_insert_with(|| super::matrix::ChannelConfig::for_channel(id)).normalize();
        }
        self.global_defaults.remember_folders = Some(self.remember_folders());
    }
    #[cfg(test)]
    pub(crate) fn set_workspace(&mut self, channel: BridgeChannel, folder: &str) {
        let folder = folder.trim();
        self.channel_mut(channel).workspace_path = (!folder.is_empty()).then(|| folder.to_owned());
        if self.remember_folders() {
            record_recent_folder(self, folder);
        }
    }

}

pub(crate) fn decode_saved_config(bytes: &[u8]) -> Result<SavedWebBridgeConfig, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|e| format!("网页桥接配置 JSON 无效：{e}"))?;
    let object = value.as_object().ok_or("网页桥接配置应为对象")?;
    let mut saved = if let Some(version) = object.get("schema_version") {
        if version.as_u64() != Some(CONFIG_SCHEMA_VERSION as u64) {
            return Err("不支持的网页桥接配置版本".into());
        }
        let config: SavedWebBridgeConfig = serde_json::from_value(value.clone()).map_err(|e| format!("网页桥接配置无效：{e}"))?;
        if config.channels.len() != BridgeChannel::ALL.len() {
            return Err("网页桥接配置缺少通道记录".into());
        }
        config
    } else {
        let mut old: LegacySavedConfig = serde_json::from_value(value.clone()).map_err(|e| format!("旧网页桥接配置无效：{e}"))?;
        old.migrate();
        let mut config = SavedWebBridgeConfig {
            focused_channel: old.focused_channel,
            onboarding_completed: old.onboarding_completed,
            tunnel_mode: old.tunnel_mode,
            tailscale_engine: old.tailscale_engine,
            tailscale_hostname: old.tailscale_hostname,
            allow_list_files: old.allow_list_files,
            wake_on_approval: old.wake_on_approval,
            presets: old.presets,
            global_defaults: old.global_defaults,
            ..SavedWebBridgeConfig::default()
        };
        // Old persisted format used top-level fields as authority. Only
        // fall back to the map when those legacy channel fields are absent.
        for id in BridgeChannel::ALL {
            let mut channel = old.channels.remove(&id).unwrap_or_else(|| super::matrix::ChannelConfig::for_channel(id));
            let keys: &[&str] = match id {
                BridgeChannel::Web => &["folder","permissionLevel","preferredPort","shellEnabled","shellAutoApprove","autoStart"],
                BridgeChannel::Local => &["localFolder","localPermissionLevel","localPort","localShellEnabled","localShellAutoApprove","localAutoStart","extensionOrigin"],
                BridgeChannel::DeepSeek => &["deepseekFolder","deepseekPermissionLevel","deepseekPort","deepseekShellEnabled","deepseekShellAutoApprove","deepseekAutoStart","deepseekExtensionOrigin"],
                BridgeChannel::GptChat => &[],
            };
            if id != BridgeChannel::GptChat && (keys.iter().any(|key| object.contains_key(*key)) || !object.get("channels").and_then(|v| v.as_object()).is_some_and(|map| map.contains_key(match id { BridgeChannel::Web=>"gemini_web", BridgeChannel::Local=>"google_studio", BridgeChannel::DeepSeek=>"deepseek_web", BridgeChannel::GptChat=>"gpt_chat" }))) {
                let (folder, port, permission, shell, auto_approve, autostart, origin) = match id {
                    BridgeChannel::Web => (Some(old.folder.clone()), old.preferred_port, old.permission_level, old.shell_enabled, old.shell_auto_approve, old.auto_start, None),
                    BridgeChannel::Local => (old.local_folder.clone(), Some(old.local_port), old.local_permission_level.unwrap_or(old.permission_level), old.local_shell_enabled.unwrap_or(true), old.local_shell_auto_approve.unwrap_or(false), old.local_auto_start.unwrap_or(false), old.extension_origin.clone()),
                    BridgeChannel::DeepSeek => (old.deepseek_folder.clone(), Some(old.deepseek_port), old.deepseek_permission_level.unwrap_or(old.permission_level), old.deepseek_shell_enabled.unwrap_or(true), old.deepseek_shell_auto_approve.unwrap_or(false), old.deepseek_auto_start.unwrap_or(false), old.deepseek_extension_origin.clone()),
                    BridgeChannel::GptChat => unreachable!(),
                };
                channel.workspace_path = folder.filter(|p| !p.trim().is_empty());
                channel.bind_port = port;
                channel.permission_level = permission;
                channel.shell_enabled = shell;
                channel.shell_auto_approve = auto_approve;
                channel.autostart = autostart;
                channel.extension_origin = origin;
            }
            config.replace_channel(id, channel);
        }
        if object.contains_key("recentFolders") || object.get("global_defaults").is_none() {
            config.global_defaults.recent_folders = old.recent_folders;
        }
        if object.contains_key("rememberFolders") || object.get("global_defaults").is_none() {
            config.global_defaults.remember_folders = Some(old.remember_folders);
        }
        config
    };
    saved.normalize();
    Ok(saved)
}

pub(crate) fn default_tailscale_hostname() -> String { "webridge".to_owned() }

pub(crate) fn default_local_port() -> u16 { 38450 }
pub(crate) fn default_deepseek_port() -> u16 { 38451 }

pub(crate) fn default_true() -> bool {
    true
}

#[path = "http_transport.rs"] mod http_transport; #[allow(unused_imports)] pub(crate) use http_transport::{     CommandDetails, CommandLog, HttpReply, LogEntry, dispatch_rpc, handle_request, host_authority,     host_matches, push_log, push_log_entry, split_request_target, };

pub(crate) enum Endpoint {
    Web {
        auth: Box<BuiltinOAuth>,
        tunnel: Arc<super::tunnel::TunnelHandle>,
    },
    Local {
        access: loopback::Access,
        tunnel: Option<Arc<super::openai_tunnel::GptTunnelHandle>>,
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
    pub(crate) fn web_endpoint(&self) -> Option<(&BuiltinOAuth, &super::tunnel::TunnelHandle)> {
        match self.endpoint.as_ref() {
            Endpoint::Web { auth, tunnel } => Some((auth, tunnel)),
            Endpoint::Local { .. } => None,
        }
    }

    pub(crate) fn openai_tunnel(&self) -> Option<&super::openai_tunnel::GptTunnelHandle> {
        match self.endpoint.as_ref() {
            Endpoint::Local {
                tunnel: Some(tunnel),
                ..
            } => Some(tunnel.as_ref()),
            _ => None,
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
        if self.port != 0 {
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
            let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(200));
        }
        if let Ok(gateway) = self.gateway.lock() {
            gateway.stop_tasks();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.ready.take();
        self.request_stop();
        if let Some(worker) = self.listener_worker.take() {
            let _ = worker.join();
        }
        if let Some((_, tunnel)) = self.web_endpoint() {
            tunnel.stop_now();
        }
        if let Some(tunnel) = self.openai_tunnel() {
            tunnel.stop_now();
        }
    }
}

#[derive(Default)]
pub(crate) struct ChannelState {
    pub(crate) error: Option<String>,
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

    #[cfg(test)]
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
    slots: [ChannelState; 4],
}

impl Channels {
    pub(crate) fn get(&self, channel: BridgeChannel) -> &ChannelState {
        &self.slots[channel as usize]
    }

    pub(crate) fn get_mut(&mut self, channel: BridgeChannel) -> &mut ChannelState {
        &mut self.slots[channel as usize]
    }

    // Detach and mark stopped under the slot lock. Destruction/join is performed
    // by the caller after releasing that lock.
    pub(crate) fn detach(&mut self, channel: Option<BridgeChannel>) -> Vec<Running> {
        let mut retired = Vec::new();
        for target in BridgeChannel::ALL.into_iter().filter(|target| channel.is_none_or(|channel| *target == channel)) {
            let slot = self.get_mut(target);
            slot.error = None;
            if let Some(running) = slot.running.take() {
                running.stop.store(true, Ordering::Release);
                push_log(&slot.logs, &format!("已停止{}", target.label()));
                retired.push(running);
            }
        }
        retired
    }

    #[cfg(test)]
    pub(crate) fn stop(&mut self, channel: Option<BridgeChannel>) {
        drop(self.detach(channel));
    }

}

pub(crate) struct WebBridgeState(pub(crate) Mutex<Channels>, pub(crate) Mutex<()>, pub(crate) Arc<AtomicBool>);

impl Default for WebBridgeState {
    fn default() -> Self {
        Self(Mutex::new(Channels::default()), Mutex::new(()), Arc::new(AtomicBool::new(true)))
    }
}

impl WebBridgeState {
    pub(crate) fn lock_lifecycle(&self) -> Result<std::sync::MutexGuard<'_, ()>, String> {
        self.1.lock().map_err(|_| "无法读取通道启停状态".into())
    }

    pub(crate) fn stop_sync(&self) {
        let Ok(_lifecycle) = self.lock_lifecycle() else { return; };
        let retired = match self.0.lock() {
            Ok(mut channels) => channels.detach(None),
            Err(_) => return,
        };
        drop(retired);
    }
}

pub(crate) fn config_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join(CONFIG_FILE_NAME))
        .map_err(|_| "无法定位应用数据目录".to_owned())
}

type ConfigStamp = Option<(Option<SystemTime>, u64)>;

struct CachedSavedConfig {
    path: PathBuf,
    stamp: ConfigStamp,
    config: SavedWebBridgeConfig,
}

fn config_cache() -> &'static Mutex<Option<CachedSavedConfig>> {
    static CACHE: OnceLock<Mutex<Option<CachedSavedConfig>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn config_file_stamp(path: &Path) -> ConfigStamp {
    fs::metadata(path)
        .ok()
        .map(|meta| (meta.modified().ok(), meta.len()))
}

pub(crate) fn load_saved_config(path: &Path) -> Result<SavedWebBridgeConfig, String> {
    let mut cache = config_cache().lock().unwrap_or_else(|poison| poison.into_inner());
    let stamp = config_file_stamp(path);
    if let Some(cached) = cache.as_ref()
        && cached.path == path
        && stamp.is_some()
        && cached.stamp == stamp
    {
        return Ok(cached.config.clone());
    }
    let saved = match fs::read(path) {
        Ok(bytes) => decode_saved_config(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => SavedWebBridgeConfig::default(),
        Err(error) => return Err(format!("无法读取网页桥接配置：{error}")),
    };
    *cache = Some(CachedSavedConfig { path: path.to_path_buf(), stamp, config: saved.clone() });
    Ok(saved)
}

pub(crate) fn write_saved_config(path: &Path, config: &SavedWebBridgeConfig) -> Result<(), String> {
    let mut canonical = config.clone();
    canonical.normalize();
    let error = |e: &dyn std::fmt::Display| format!("无法保存网页桥接设置：{e}");
    let parent = path.parent().ok_or("无法定位网页桥接设置目录")?;
    fs::create_dir_all(parent).map_err(|e| error(&e))?;
    let bytes = serde_json::to_vec_pretty(&canonical).map_err(|e| error(&e))?;
    let mut cache = config_cache().lock().unwrap_or_else(|poison| poison.into_inner());
    let tmp = parent.join(format!("{CONFIG_FILE_NAME}.tmp.{}", std::process::id()));
    let result = fs::write(&tmp, &bytes).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| error(&e))?;
    *cache = Some(CachedSavedConfig {
        path: path.to_path_buf(),
        stamp: config_file_stamp(path),
        config: canonical,
    });
    Ok(())
}

pub(crate) fn record_recent_folder(saved: &mut SavedWebBridgeConfig, folder: &str) {
    let normalized = folder.trim();
    if normalized.is_empty() {
        return;
    }
    saved.global_defaults
        .recent_folders
        .retain(|item| !item.eq_ignore_ascii_case(normalized));
    saved.global_defaults.recent_folders.insert(0, normalized.to_owned());
    saved.global_defaults.recent_folders.truncate(MAX_RECENT_FOLDERS);
}

pub(crate) fn remove_recent_folder(saved: &mut SavedWebBridgeConfig, folder: &str) {
    let normalized = folder.trim();
    saved.global_defaults
        .recent_folders
        .retain(|item| !item.eq_ignore_ascii_case(normalized));
}
static CHANGE_REVISION: AtomicU64 = AtomicU64::new(0);

pub(crate) fn change_revision() -> u64 {
    CHANGE_REVISION.load(Ordering::Acquire)
}

#[derive(Clone, Serialize)]
struct ChannelChange {
    revision: u64,
    channel_id: Option<BridgeChannel>,
}

pub(crate) fn emit_change(app: &AppHandle, channel_id: Option<BridgeChannel>, wake_window: bool) {
    let revision = CHANGE_REVISION.fetch_add(1, Ordering::AcqRel) + 1;
    let _ = app.emit("gemini-web-changed", ChannelChange { revision, channel_id });
    if wake_window {
        let _ = crate::tray::ensure_main_window(app);
    }
}

pub(crate) fn notify_ui(app: Option<&AppHandle>, wake_window: bool) {
    if let Some(handle) = app {
        emit_change(handle, None, wake_window);
    }
}

#[tauri::command]
pub(crate) async fn gemini_web_choose_folder() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(crate::app::pick_windows_workspace_folder)
        .await
        .map_err(|_| "无法打开文件夹选择器".to_string())?
        .map_err(|_| "无法选择文件夹".to_string())
}

