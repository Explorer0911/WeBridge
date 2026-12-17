use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::{Arc, Mutex}, time::{Duration, Instant}};
use tauri::{AppHandle, Manager, State};

use crate::credentials::{CredentialStore, SecretString, WindowsCredentialStore};

use super::{
    oauth::{ApprovedClientSummary, PendingOAuthPreview},
    tunnel::{TailscaleEngine, TunnelMode, TunnelSnapshot},
    gateway::PresetCommand,
    commands::{gateway_activity_from, open_workspace, start_bridge_inner},
    config_and_state::{
        BridgeChannel, Channels, Endpoint, Logs, SavedWebBridgeConfig, WebBridgeState, config_file_path,
        load_saved_config, notify_ui, record_recent_folder, write_saved_config,
    },
    gateway::{Gateway, PermissionLevel},
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ChannelConfig {
    pub(crate) enabled: bool,
    pub(crate) bind_port: Option<u16>,
    pub(crate) workspace_path: Option<String>,
    pub(crate) follow_global_workspace: bool,
    #[serde(with = "channel_permission")]
    pub(crate) permission_level: PermissionLevel,
    pub(crate) shell_enabled: bool,
    pub(crate) shell_auto_approve: bool,
    pub(crate) autostart: bool,
    pub(crate) bridge_endpoint_note: Option<String>,
    pub(crate) tunnel_id: Option<String>,
    pub(crate) extension_origin: Option<String>,
}

mod channel_permission {
    use super::PermissionLevel;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Mode {
        ReadOnly,
        Approval,
        AutoRead,
        DirectReadWrite,
    }

    pub(super) fn serialize<S: Serializer>(
        value: &PermissionLevel,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mode = match value {
            PermissionLevel::ReadOnly => Mode::ReadOnly,
            PermissionLevel::Approval => Mode::Approval,
            PermissionLevel::AutoRead => Mode::AutoRead,
            PermissionLevel::DirectReadWrite => Mode::DirectReadWrite,
        };
        mode.serialize(serializer)
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PermissionLevel, D::Error> {
        Ok(match Mode::deserialize(deserializer)? {
            Mode::ReadOnly => PermissionLevel::ReadOnly,
            Mode::Approval => PermissionLevel::Approval,
            Mode::AutoRead => PermissionLevel::AutoRead,
            Mode::DirectReadWrite => PermissionLevel::DirectReadWrite,
        })
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Theme {
    #[default]
    Default,
    Blue,
    Plaster,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct GlobalDefaults {
    theme: Theme,
    pub(crate) workspace_path: Option<String>,
    pub(crate) recent_folders: Vec<String>,
    pub(crate) remember_folders: Option<bool>,
}

impl ChannelConfig {
    pub(crate) fn for_channel(id: BridgeChannel) -> Self {
        Self {
            bind_port: match id { BridgeChannel::Web => None, BridgeChannel::Local => Some(38450), BridgeChannel::DeepSeek => Some(38451), BridgeChannel::GptChat => Some(38452) },
            permission_level: PermissionLevel::AutoRead,
            shell_enabled: true,
            ..Self::default()
        }
    }

    pub(crate) fn normalize(&mut self) {
        self.shell_enabled &= self.permission_level != PermissionLevel::ReadOnly;
        self.shell_auto_approve &=
            self.shell_enabled && self.permission_level == PermissionLevel::DirectReadWrite;
    }

    pub(crate) fn effective_workspace(&self, defaults: &GlobalDefaults) -> Option<String> {
        if self.follow_global_workspace {
            defaults.workspace_path.clone()
        } else {
            self.workspace_path
                .clone()
                .or_else(|| defaults.workspace_path.clone())
        }
    }
}

pub(crate) fn notify_channel(app: &AppHandle, id: BridgeChannel, wake_window: bool) {
    super::config_and_state::emit_change(app, Some(id), wake_window);
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ChannelPhase {
    Stopped,
    Starting,
    Ready,
    Reconnecting,
    Fault,
}

#[derive(Serialize)]
struct WebConnectionSnapshot {
    tunnel: TunnelSnapshot,
    pending_oauth: Vec<PendingOAuthPreview>,
    approved_clients: Vec<ApprovedClientSummary>,
}

#[derive(Serialize)]
pub(crate) struct ChannelSnapshot {
    channel_id: BridgeChannel,
    status: ChannelPhase,
    running: bool,
    enabled: bool,
    config: ChannelConfig,
    workspace_path: Option<String>,
    mcp_url: Option<String>,
    listening_addr: Option<String>,
    port: Option<u16>,
    active_sessions: usize,
    diagnostics: super::connection_diagnostics::DiagnosticSnapshot,
    last_error: Option<String>,
    connection_detail: Option<String>,
    runtime_key_saved: bool,
    runtime_key_length: Option<usize>,
    pending: Vec<Value>,
    recent_changes: Vec<Value>,
    logs: Vec<Value>,
    preset_tasks: Vec<Value>,
    web_connection: Option<WebConnectionSnapshot>,
    loopback_guide: Option<super::loopback::GuideStatus>,
}

#[derive(Serialize)]
struct SharedSettingsSnapshot {
    onboarding_completed: bool,
    tunnel_mode: TunnelMode,
    tailscale_engine: TailscaleEngine,
    tailscale_hostname: String,
    allow_list_files: bool,
    wake_on_approval: bool,
    presets: Vec<PresetCommand>,
}

#[derive(Serialize)]
pub(crate) struct ChannelMatrixSnapshot {
    revision: u64,
    focused_channel: BridgeChannel,
    global_defaults: GlobalDefaults,
    shared_settings: SharedSettingsSnapshot,
    channels: std::collections::BTreeMap<BridgeChannel, ChannelSnapshot>,
}

// Clone only owned runtime handles while the global slot lock is held.
struct RuntimeSnapshotSource {
    gateway: Arc<Mutex<Gateway>>,
    endpoint: Arc<Endpoint>,
    folder: String,
    port: u16,
}

impl RuntimeSnapshotSource {
    fn web_endpoint(&self) -> Option<(&super::oauth::BuiltinOAuth, &super::tunnel::TunnelHandle)> {
        match self.endpoint.as_ref() {
            Endpoint::Web { auth, tunnel } => Some((auth, tunnel)),
            _ => None,
        }
    }

    fn openai_tunnel(&self) -> Option<&super::openai_tunnel::GptTunnelHandle> {
        match self.endpoint.as_ref() {
            Endpoint::Local { tunnel: Some(tunnel), .. } => Some(tunnel.as_ref()),
            _ => None,
        }
    }
}

struct ChannelSnapshotSource {
    running: Option<RuntimeSnapshotSource>,
    had_running: bool,
    error: Option<String>,
    logs: Logs,
}

impl ChannelSnapshotSource {
    fn capture(channels: &Channels, id: BridgeChannel) -> Self {
        let slot = channels.get(id);
        Self {
            running: slot.active().map(|r| RuntimeSnapshotSource {
                gateway: Arc::clone(&r.gateway),
                endpoint: Arc::clone(&r.endpoint),
                folder: r.folder.clone(),
                port: r.port,
            }),
            had_running: slot.running.is_some(),
            error: slot.error.clone(),
            logs: Arc::clone(&slot.logs),
        }
    }

    // Prevent labeling a replacement runtime or changed workspace with a stale folder.
    fn still_current(&self, channels: &Channels, id: BridgeChannel) -> bool {
        let slot = channels.get(id);
        match (&self.running, slot.active()) {
            (Some(old), Some(new)) => Arc::ptr_eq(&old.gateway, &new.gateway) && old.folder == new.folder,
            (None, None) => self.had_running == slot.running.is_some() && self.error == slot.error,
            _ => false,
        }
    }
}

#[cfg(test)]
pub(crate) fn snapshot_channel(
    saved: &SavedWebBridgeConfig,
    channels: &Channels,
    channel: BridgeChannel,
    runtime_key_metadata: RuntimeKeyMetadata,
) -> Result<ChannelSnapshot, String> {
    snapshot_from_source(saved, &ChannelSnapshotSource::capture(channels, channel), channel, runtime_key_metadata)
}

fn snapshot_from_source(
    saved: &SavedWebBridgeConfig,
    source: &ChannelSnapshotSource,
    channel: BridgeChannel,
    runtime_key_metadata: RuntimeKeyMetadata,
) -> Result<ChannelSnapshot, String> {
    let running = source.running.as_ref();
    let config = saved.channel_config(channel);
    let workspace_path = running.map(|r| r.folder.clone())
        .or_else(|| config.effective_workspace(&saved.global_defaults));
    let web_connection = running.and_then(|r| r.web_endpoint()).map(|(auth, handle)| {
        let (pending_oauth, approved_clients) = auth.snapshot();
        WebConnectionSnapshot { tunnel: handle.snapshot(), pending_oauth, approved_clients }
    });
    let loopback_guide = match (channel, running.map(|r| r.endpoint.as_ref())) {
        (BridgeChannel::Local | BridgeChannel::DeepSeek, Some(super::config_and_state::Endpoint::Local { access, .. })) => Some(access.guide_snapshot()?),
        _ => None,
    };
    let gpt_status = running.and_then(|r| r.openai_tunnel()).map(|handle| handle.snapshot());
    let connection_detail = gpt_status.as_ref().and_then(|ts| ts.detail.clone());
    let (mcp_url, status, last_error) = match running {
        Some(_) if channel == BridgeChannel::Web => {
            let tunnel = web_connection.as_ref().map(|c| &c.tunnel);
            let url = tunnel.filter(|ts| ts.state == "ready")
                .and_then(|ts| ts.public_base_url.as_ref()).map(|base| format!("{base}/mcp"));
            let phase = match tunnel.map(|ts| ts.state.as_str()) {
                Some("ready") => ChannelPhase::Ready,
                Some("error") => ChannelPhase::Fault,
                Some("reconnecting") => ChannelPhase::Reconnecting,
                _ => ChannelPhase::Starting,
            };
            let error = tunnel.and_then(|ts| ts.detail.clone()).filter(|_| matches!(phase, ChannelPhase::Fault));
            (url, phase, error)
        }
        Some(r) if channel == BridgeChannel::GptChat => {
            let phase = match gpt_status.as_ref().map(|ts| ts.phase) {
                Some("ready") => ChannelPhase::Ready,
                Some("fault") => ChannelPhase::Fault,
                Some("reconnecting") => ChannelPhase::Reconnecting,
                Some("stopped") => ChannelPhase::Stopped,
                _ => ChannelPhase::Starting,
            };
            let url = matches!(phase, ChannelPhase::Ready).then(|| format!("http://127.0.0.1:{}/mcp", r.port));
            let error = connection_detail.clone().filter(|_| matches!(phase, ChannelPhase::Fault));
            (url, phase, error)
        }
        Some(r) => {
            let route = if channel == BridgeChannel::DeepSeek { "/deepseek/mcp" } else { "/mcp" };
            (Some(format!("http://127.0.0.1:{}{route}", r.port)), ChannelPhase::Ready, None)
        }
        None if source.error.is_some() || source.had_running => (
            None, ChannelPhase::Fault,
            Some(source.error.clone().unwrap_or_else(|| "桥接监听已退出".into())),
        ),
        None => (None, ChannelPhase::Stopped, None),
    };
    let activity = gateway_activity_from(running.map(|r| r.gateway.as_ref()))?;
    let listener=if running.is_some() {"listening"} else if matches!(status,ChannelPhase::Fault) {"fault"} else {"stopped"};
    let transport=if running.is_none() {"unavailable"} else if matches!(channel,BridgeChannel::Local|BridgeChannel::DeepSeek) {
        if activity.connection_evidence.last_authenticated_ms.is_some() {"observed"} else {"waiting"}
    } else {match status {ChannelPhase::Ready=>"ready",ChannelPhase::Reconnecting=>"reconnecting",ChannelPhase::Fault=>"fault",ChannelPhase::Starting=>"starting",ChannelPhase::Stopped=>"unavailable"}};
    let mut diagnostics=super::connection_diagnostics::DiagnosticSnapshot::project(listener,transport,activity.active_sessions,activity.connection_evidence);
    diagnostics.control_plane=gpt_status.map(|status|status.control_plane);
    let logs: Vec<_> = source.logs.lock().map_err(|_| "无法读取诊断日志")?.iter().cloned().collect();
    let annotate = |mut entry: Value| {
        if let Some(object) = entry.as_object_mut() {
            object.insert("channel_id".into(), json!(channel));
            object.insert("workspace_path".into(), json!(workspace_path));
        }
        entry
    };
    let (runtime_key_saved, runtime_key_length) = runtime_key_metadata;
    Ok(ChannelSnapshot {
        channel_id: channel,
        enabled: running.is_some() || (config.enabled && matches!(status, ChannelPhase::Fault)),
        status,
        running: running.is_some(),
        config,
        mcp_url,
        listening_addr: running.map(|r| format!("127.0.0.1:{}", r.port)),
        port: running.map(|r| r.port),
        active_sessions: activity.active_sessions,
        diagnostics,
        last_error,
        connection_detail,
        runtime_key_saved,
        runtime_key_length,
        pending: activity.pending.into_iter().map(|p| annotate(json!(p))).collect(),
        recent_changes: activity.recent_changes.into_iter().map(|c| annotate(json!(c))).collect(),
        logs: logs.into_iter().map(|log| annotate(json!(log))).collect(),
        preset_tasks: activity.preset_tasks,
        web_connection,
        loopback_guide,
        workspace_path,
    })
}

#[tauri::command]
pub(crate) fn get_channel_matrix(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    channel_id: Option<BridgeChannel>,
    channel_ids: Option<Vec<BridgeChannel>>,
) -> Result<ChannelMatrixSnapshot, String> {
    let selected = |id: BridgeChannel| channel_ids.as_ref().map_or_else(|| channel_id.is_none_or(|requested| requested == id), |ids| ids.contains(&id));
    let path = config_file_path(&app)?;
    for _ in 0..3 {
        let revision = super::config_and_state::change_revision();
        let (saved, sources) = {
            let channels = state.0.lock().map_err(|_| "无法读取桥接状态")?;
            let saved = load_saved_config(&path)?;
            let sources: Vec<_> = BridgeChannel::ALL.into_iter().filter(|id| selected(*id))
                .map(|id| (id, ChannelSnapshotSource::capture(&channels, id))).collect();
            (saved, sources)
        };
        // Gateway locks, OAuth/credential reads, and JSON assembly are outside the slot lock.
        let mut snapshots = std::collections::BTreeMap::new();
        for (id, source) in &sources {
            let metadata = if *id == BridgeChannel::GptChat { read_runtime_key_metadata() } else { (false, None) };
            snapshots.insert(*id, snapshot_from_source(&saved, source, *id, metadata)?);
        }
        let unchanged = {
            let channels = state.0.lock().map_err(|_| "无法读取桥接状态")?;
            sources.iter().all(|(id, source)| source.still_current(&channels, *id))
        };
        if !unchanged { continue; }
        return Ok(ChannelMatrixSnapshot {
        revision,
        focused_channel: saved.focused_channel,
        global_defaults: saved.global_defaults,
        shared_settings: SharedSettingsSnapshot {
            onboarding_completed: saved.onboarding_completed,
            tunnel_mode: saved.tunnel_mode,
            tailscale_engine: saved.tailscale_engine,
            tailscale_hostname: saved.tailscale_hostname,
            allow_list_files: saved.allow_list_files,
            wake_on_approval: saved.wake_on_approval,
            presets: saved.presets,
        },
        channels: snapshots,
        });
    }
    Err("通道正在切换，请重试状态查询".into())
}

#[tauri::command]
pub(crate) fn focus_channel(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    channel_id: BridgeChannel,
) -> Result<(), String> {
    let _channels = state.0.lock().map_err(|_| "无法读取桥接状态")?;
    let path = config_file_path(&app)?;
    let mut saved = load_saved_config(&path)?;
    if saved.focused_channel == channel_id { return Ok(()); }
    saved.focused_channel = channel_id;
    write_saved_config(&path, &saved)
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ChannelStartOptions {
    pub(crate) bind_port: Option<u16>,
    pub(crate) extension_origin: Option<String>,
    pub(crate) tailscale_engine: Option<TailscaleEngine>,
    pub(crate) tailscale_hostname: Option<String>,
    pub(crate) tailscale_auth_key: Option<String>,
}

pub(crate) fn apply_start_options(
    saved: &mut SavedWebBridgeConfig,
    channel: BridgeChannel,
    options: &ChannelStartOptions,
) -> Result<ChannelConfig, String> {
    let mut config = saved.channel_config(channel);
    if let Some(port) = options.bind_port { config.bind_port = Some(port); }
    if let Some(origin) = &options.extension_origin {
        if !matches!(channel, BridgeChannel::Local | BridgeChannel::DeepSeek) {
            return Err("仅浏览器扩展通道支持 Origin 配置".into());
        }
        config.extension_origin = super::loopback::validate_extension_origin(Some(origin))?;
    }
    if channel == BridgeChannel::Web {
        if let Some(engine) = options.tailscale_engine { saved.tailscale_engine = engine; }
        if let Some(hostname) = &options.tailscale_hostname { saved.tailscale_hostname = hostname.clone(); }
        if saved.tailscale_engine == TailscaleEngine::Embedded {
            saved.tailscale_hostname = super::tunnel::validate_hostname(&saved.tailscale_hostname)?;
        }
    } else if options.tailscale_engine.is_some() || options.tailscale_hostname.is_some() || options.tailscale_auth_key.is_some() {
        return Err("仅 Web 通道支持 Tailscale 配置".into());
    }
    config.normalize();
    Ok(config)
}

fn toggle(app: &AppHandle, channel: BridgeChannel, enabled: bool, options: ChannelStartOptions) -> Result<(), String> {
    let state = app.state::<WebBridgeState>();
    let path = config_file_path(app)?;
    if !enabled {
        let retired = state.0.lock().map_err(|_| "无法读取桥接状态")?.detach(Some(channel));
        drop(retired);
    }
    let result = (|| {
        let should_start = {
            let channels = state.0.lock().map_err(|_| "无法读取桥接状态")?;
            let mut saved = load_saved_config(&path)?;
            saved.channel_mut(channel).enabled = enabled;
            write_saved_config(&path, &saved)?;
            enabled && channels.get(channel).active().is_none()
        };
        if should_start { start_bridge_inner(app, &state, channel, options).map(|_| ()) } else { Ok(()) }
    })();
    if let Err(error) = &result {
        if let Ok(mut channels) = state.0.lock() {
            let slot = channels.get_mut(channel);
            if slot.active().is_none() {
                slot.error = Some(error.clone());
            }
        }
    }
    notify_channel(app, channel, false);
    result
}

#[tauri::command]
pub(crate) async fn set_channel_enabled(
    app: AppHandle,
    channel_id: BridgeChannel,
    enabled: bool,
    options: Option<ChannelStartOptions>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<WebBridgeState>();
        let _lifecycle = state.lock_lifecycle()?;
        toggle(&app, channel_id, enabled, options.unwrap_or_default())
    })
    .await
    .map_err(|_| "桥接任务未完成")?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChannelToggle {
    channel_id: BridgeChannel,
    enabled: bool,
}

#[tauri::command]
pub(crate) async fn set_channels_batch(
    app: AppHandle,
    channels: Vec<ChannelToggle>,
) -> Result<Value, String> {
    if channels.len() > BridgeChannel::ALL.len()
        || channels
            .iter()
            .map(|entry| entry.channel_id)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != channels.len()
    {
        return Err("通道应唯一".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<WebBridgeState>();
        let _lifecycle = state.lock_lifecycle()?;
        Ok(Value::Array(
            channels
                .into_iter()
                .map(|entry| {
                    let result = toggle(&app, entry.channel_id, entry.enabled, ChannelStartOptions::default());
                    json!({"channel_id":entry.channel_id, "error":result.err()})
                })
                .collect(),
        ))
    })
    .await
    .map_err(|_| "批量操作未完成".to_owned())?
}

fn bounded_path(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn validate_tunnel_id(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(trimmed) = bounded_path(value) else {
        return Ok(None);
    };
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.len() > 128
        || trimmed.chars().any(|ch| !ch.is_ascii_alphanumeric() && !matches!(ch, '_' | '-'))
        || lower.starts_with("sk-")
        || lower.contains("bearer")
    {
        return Err("Tunnel ID 格式无效，请填写 OpenAI 控制台生成的 tunnel_ 编号".into());
    }
    Ok(Some(trimmed))
}

pub(crate) type RuntimeKeyMetadata = (bool, Option<usize>);
static RUNTIME_KEY_METADATA: Mutex<Option<(Instant, RuntimeKeyMetadata)>> = Mutex::new(None);

fn read_runtime_key_metadata() -> RuntimeKeyMetadata {
    let mut cache = RUNTIME_KEY_METADATA.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some((checked, metadata)) = *cache
        && checked.elapsed() < Duration::from_secs(5)
    {
        return metadata;
    }
    let metadata = match WindowsCredentialStore::default().read_runtime_api_key() {
        Ok(Some(secret)) => (true, Some(secret.expose_secret().chars().count())),
        _ => (false, None),
    };
    *cache = Some((Instant::now(), metadata));
    metadata
}

#[tauri::command]
pub(crate) async fn save_gpt_tunnel_credentials(
    app: AppHandle,
    tunnel_id: String,
    runtime_key: Option<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<WebBridgeState>();
        let path = config_file_path(&app)?;
        let _lifecycle = state.lock_lifecycle()?;
        let normalized_tunnel = validate_tunnel_id(Some(&tunnel_id))?
            .ok_or_else(|| "请输入 Tunnel ID".to_owned())?;
        let replacement_key = runtime_key.as_deref().map(str::trim).filter(|value| !value.is_empty());
        if let Some(raw_key) = replacement_key {
            let secret = SecretString::new(raw_key.to_owned())
                .map_err(|_| "Runtime API Key 格式无效".to_owned())?;
            let mut cache = RUNTIME_KEY_METADATA.lock().unwrap_or_else(|poison| poison.into_inner());
            WindowsCredentialStore::default()
                .save_runtime_api_key(&secret)
                .map_err(|_| "无法安全保存 Runtime API Key 到 Windows 安全凭据".to_owned())?;
            *cache = Some((Instant::now(), (true, Some(raw_key.chars().count()))));
        }
        let (restart, retired) = {
            let mut channels = state.0.lock().map_err(|_| "无法读取桥接状态")?;
            let mut saved = load_saved_config(&path)?;
            let channel = BridgeChannel::GptChat;
            let mut config = saved.channel_config(channel);
            let changed = config.tunnel_id.as_deref() != Some(normalized_tunnel.as_str()) || replacement_key.is_some();
            config.tunnel_id = Some(normalized_tunnel);
            saved.replace_channel(channel, config);
            write_saved_config(&path, &saved)?;
            let slot = channels.get(channel);
            let active = slot.active();
            let faulted = slot.error.is_some() || slot.running.is_some() && active.is_none()
                || active.and_then(|running| running.openai_tunnel())
                    .is_some_and(|tunnel| tunnel.snapshot().phase == "fault");
            let restart = faulted || changed && active.is_some();
            let retired = if restart { channels.detach(Some(channel)) } else { Vec::new() };
            (restart, retired)
        };
        drop(retired);
        if restart {
            return toggle(&app, BridgeChannel::GptChat, true, ChannelStartOptions::default());
        }
        notify_channel(&app, BridgeChannel::GptChat, false);
        Ok(())
    })
    .await
    .map_err(|_| "保存 GPT Tunnel 凭据任务未完成".to_owned())?
}

fn merge_channel_patch(channel_id: BridgeChannel, old: &ChannelConfig, patch: &Value) -> Result<ChannelConfig, String> {
    let mut merged = json!(old);
    let fields = patch.as_object().ok_or("配置应为对象")?;
    if fields.contains_key("enabled") {
        return Err("请通过通道开关启停".to_owned());
    }
    for (key, value) in fields {
        merged[key] = value.clone();
    }
    let mut config: ChannelConfig =
        serde_json::from_value(merged).map_err(|_| "通道配置无效")?;
    config.workspace_path = bounded_path(config.workspace_path.as_deref());
    config.bridge_endpoint_note = bounded_path(config.bridge_endpoint_note.as_deref());
    config.tunnel_id = validate_tunnel_id(config.tunnel_id.as_deref())?;
    if matches!(channel_id, BridgeChannel::Local | BridgeChannel::DeepSeek) {
        config.extension_origin = super::loopback::validate_extension_origin(config.extension_origin.as_deref())?;
    } else if config.extension_origin.is_some() {
        return Err("仅浏览器扩展通道支持 Origin 配置".into());
    }
    if config.bridge_endpoint_note.as_ref().is_some_and(|note| {
        note.len() > 300
            || note.contains("://")
            || note.to_ascii_lowercase().contains("bearer")
            || note.contains("sk-")
    }) {
        return Err("连接备注只能填写简短名称，请勿填写认证地址或凭据".into());
    }
    config.normalize();
    Ok(config)
}

#[tauri::command]
pub(crate) async fn update_channel_config(
    app: AppHandle,
    channel_id: BridgeChannel,
    patch: Value,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<WebBridgeState>();
        let path = config_file_path(&app)?;
        let _lifecycle = state.lock_lifecycle()?;
        let (restart, retired) = {
            let mut channels = state.0.lock().map_err(|_| "无法读取桥接状态")?;
            let mut saved = load_saved_config(&path)?;
            let old = saved.channel_config(channel_id);
            let config = merge_channel_patch(channel_id, &old, &patch)?;
            let effective = config.effective_workspace(&saved.global_defaults);
            let slot = channels.get_mut(channel_id);
            let active = slot.active().is_some();
            let workspace_changed = config.workspace_path != old.workspace_path || config.follow_global_workspace != old.follow_global_workspace;
            let restart = active && (config.bind_port != old.bind_port || config.extension_origin != old.extension_origin
                || (channel_id == BridgeChannel::GptChat && config.tunnel_id != old.tunnel_id));
            let workspace = if workspace_changed || restart { effective.as_deref().map(open_workspace).transpose()? } else { None };
            if active && (workspace_changed || restart) && workspace.is_none() {
                return Err("运行中的通道需要工作目录".into());
            }
            if workspace_changed && saved.remember_folders() {
                if let Some(folder) = &config.workspace_path {
                    record_recent_folder(&mut saved, folder);
                }
            }
            saved.replace_channel(channel_id, config.clone());
            write_saved_config(&path, &saved)?;
            if !restart && let Some(running) = slot.running.as_mut().filter(|_| active) {
                if let (Some(workspace), Some(folder)) = (workspace, effective) {
                    running.use_workspace(workspace, folder)?;
                }
                let mut gateway = running.gateway.lock().map_err(|_| "无法读取网关状态")?;
                gateway.set_permission(config.permission_level);
                gateway.set_shell_enabled(config.shell_enabled);
                gateway.set_shell_auto_approve(config.shell_auto_approve);
            }
            if workspace_changed {
                super::config_and_state::push_log(&channels.get(channel_id).logs, "已更新通道工作目录");
            }
            if config.permission_level != old.permission_level || config.shell_enabled != old.shell_enabled || config.shell_auto_approve != old.shell_auto_approve {
                super::config_and_state::push_log(&channels.get(channel_id).logs, "已更新通道权限策略");
            }
            let retired = if restart { channels.detach(Some(channel_id)) } else { Vec::new() };
            (restart, retired)
        };
        drop(retired);
        if restart {
            toggle(&app, channel_id, true, ChannelStartOptions::default())?;
        }
        notify_channel(&app, channel_id, false);
        Ok(())
    })
    .await
    .map_err(|_| "通道设置未完成".to_owned())?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SharedSettingsPatch {
    allow_list_files: Option<bool>,
    wake_on_approval: Option<bool>,
    remember_folders: Option<bool>,
}

#[tauri::command]
pub(crate) fn update_shared_settings(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    patch: SharedSettingsPatch,
) -> Result<(), String> {
    let _lifecycle = state.lock_lifecycle()?;
    let path = config_file_path(&app)?;
    let channels = state.0.lock().map_err(|_| "无法读取桥接状态")?;
    let mut saved = load_saved_config(&path)?;
    if let Some(value) = patch.allow_list_files { saved.allow_list_files = value; }
    if let Some(value) = patch.wake_on_approval { saved.wake_on_approval = value; }
    if let Some(value) = patch.remember_folders { saved.global_defaults.remember_folders = Some(value); }
    // Acquire all relevant guards before committing; avoid a partial live policy update.
    let mut gateways = Vec::new();
    if patch.allow_list_files.is_some() {
        for id in BridgeChannel::ALL {
            if let Some(running) = channels.get(id).active() {
                gateways.push(running.gateway.lock().map_err(|_| "无法读取网关状态")?);
            }
        }
    }
    write_saved_config(&path, &saved)?;
    for gateway in &mut gateways { gateway.allow_list_files = saved.allow_list_files; }
    state.2.store(saved.wake_on_approval, std::sync::atomic::Ordering::Release);
    drop(gateways);
    drop(channels);
    notify_ui(Some(&app), false);
    Ok(())
}

#[tauri::command]
pub(crate) fn update_channel_defaults(
    app: AppHandle,
    state: State<'_, WebBridgeState>,
    defaults: GlobalDefaults,
) -> Result<(), String> {
    let _lifecycle = state.lock_lifecycle()?;
    let path = config_file_path(&app)?;
    let mut channels = state.0.lock().map_err(|_| "无法读取桥接状态")?;
    let mut saved = load_saved_config(&path)?;
    let folder = bounded_path(defaults.workspace_path.as_deref());
    let followers: Vec<_> = BridgeChannel::ALL
        .into_iter()
        .filter(|id| {
            (saved.channel_config(*id).follow_global_workspace
                || saved.channel_config(*id).workspace_path.is_none())
                && channels.get(*id).active().is_some()
        })
        .collect();
    if !followers.is_empty() && folder.is_none() {
        return Err("跟随默认目录的通道仍在运行".into());
    }
    let mut prepared = Vec::new();
    if let Some(folder) = &folder {
        if followers.is_empty() {
            open_workspace(folder)?;
        }
        for id in followers {
            prepared.push((id, open_workspace(folder)?));
        }
    }
    saved.global_defaults.workspace_path = folder.clone();
    saved.global_defaults.theme = defaults.theme;
    if let Some(remember) = defaults.remember_folders {
        saved.global_defaults.remember_folders = Some(remember);
    }
    if saved.remember_folders() {
        if let Some(folder) = &folder {
            record_recent_folder(&mut saved, folder);
        }
    }
    write_saved_config(&path, &saved)?;
    for (id, workspace) in prepared {
        if let (Some(r), Some(folder)) = (channels.get_mut(id).running.as_mut(), folder.as_ref()) {
            r.use_workspace(workspace, folder.clone())?;
        }
        // The shared defaults update emits a single full invalidation below.
    }
    notify_ui(Some(&app), false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_defaults_are_independent_and_shell_policy_normalizes() {
        let mut saved = SavedWebBridgeConfig::default();
        let mut gpt = saved.channel_config(BridgeChannel::GptChat);
        gpt.workspace_path = Some("Project D".into());
        gpt.permission_level = PermissionLevel::ReadOnly;
        gpt.enabled = true;
        gpt.shell_enabled = true;
        gpt.shell_auto_approve = true;
        saved.focused_channel = BridgeChannel::GptChat;
        saved.replace_channel(BridgeChannel::GptChat, gpt);
        let roundtrip: SavedWebBridgeConfig = serde_json::from_value(json!(&saved)).unwrap();
        let gpt = roundtrip.channel_config(BridgeChannel::GptChat);
        assert_eq!(roundtrip.focused_channel, BridgeChannel::GptChat);
        assert_eq!(gpt.workspace_path.as_deref(), Some("Project D"));
        assert!(gpt.enabled && !gpt.shell_enabled && !gpt.shell_auto_approve);
        assert!(!roundtrip.channel_config(BridgeChannel::Web).enabled);
        assert_eq!(roundtrip.channel_config(BridgeChannel::Local).bind_port, Some(38450));
        assert_eq!(roundtrip.channel_config(BridgeChannel::DeepSeek).bind_port, Some(38451));
    }
}

#[cfg(test)]
mod snapshot_contract_tests {
    use super::*;

    #[test]
    fn stopped_and_faulted_channels_keep_independent_config_and_status() {
        let mut saved = SavedWebBridgeConfig::default();
        saved.global_defaults.workspace_path = Some("global".into());
        saved.channel_mut(BridgeChannel::Local).follow_global_workspace = true;
        saved.channel_mut(BridgeChannel::GptChat).workspace_path = Some("gpt".into());
        saved.channel_mut(BridgeChannel::GptChat).enabled = true;
        let mut channels = Channels::default();
        channels.get_mut(BridgeChannel::GptChat).error = Some("tunnel failed".into());
        let local = json!(snapshot_channel(&saved, &channels, BridgeChannel::Local, (false,None)).unwrap());
        let gpt = json!(snapshot_channel(&saved, &channels, BridgeChannel::GptChat, (true,Some(24))).unwrap());
        assert_eq!(local["status"], "stopped");
        assert_eq!(local["running"], false);
        assert_eq!(local["workspace_path"], "global");
        assert_eq!(local["config"]["workspace_path"], Value::Null);
        assert_eq!(local["config"]["permission_level"], "auto_read");
        assert_eq!(gpt["status"], "fault");
        assert_eq!(gpt["running"], false);
        assert_eq!(gpt["enabled"], true);
        assert_eq!(gpt["last_error"], "tunnel failed");
        assert_eq!(gpt["workspace_path"], "gpt");
        assert_eq!(gpt["runtime_key_length"], 24);
        for key in ["pending","recent_changes","logs","preset_tasks"] {
            assert!(gpt[key].as_array().unwrap().is_empty());
        }
        assert!(gpt["web_connection"].is_null());
    }
}


#[cfg(test)]
mod channel_operation_tests {
    use super::*;

    #[test]
    fn patch_reuses_normalized_policy_and_rejects_transport_fields_on_wrong_channel() {
        for id in BridgeChannel::ALL {
            let original = ChannelConfig::for_channel(id);
            let elevated = merge_channel_patch(id, &original, &json!({
                "permission_level":"direct_read_write", "shell_enabled":true, "shell_auto_approve":true
            })).unwrap();
            assert!(elevated.shell_enabled && elevated.shell_auto_approve);
            let read_only = merge_channel_patch(id, &elevated, &json!({"permission_level":"read_only"})).unwrap();
            assert!(!read_only.shell_enabled && !read_only.shell_auto_approve);
            let attempted = merge_channel_patch(id, &read_only, &json!({"shell_enabled":true,"shell_auto_approve":true})).unwrap();
            assert_eq!(attempted.permission_level, PermissionLevel::ReadOnly);
            assert!(!attempted.shell_enabled && !attempted.shell_auto_approve);
            assert_eq!(attempted.bind_port, original.bind_port);
            assert!(merge_channel_patch(id, &original, &json!({"enabled":true})).is_err());
        }
        let gpt = ChannelConfig::for_channel(BridgeChannel::GptChat);
        assert!(merge_channel_patch(BridgeChannel::GptChat, &gpt, &json!({"extension_origin":"chrome-extension://abcdefghijklmnopabcdefghijklmnop"})).is_err());
    }

    #[test]
    fn start_options_only_change_selected_connection_fields() {
        let mut saved = SavedWebBridgeConfig::default();
        saved.channel_mut(BridgeChannel::Local).permission_level = PermissionLevel::ReadOnly;
        let before = json!(saved);
        let options = ChannelStartOptions { bind_port: Some(0), extension_origin: Some("chrome-extension://abcdefghijklmnopabcdefghijklmnop".into()), ..Default::default() };
        let selected = apply_start_options(&mut saved, BridgeChannel::Local, &options).unwrap();
        assert_eq!(selected.bind_port, Some(0));
        assert_eq!(selected.permission_level, PermissionLevel::ReadOnly);
        assert!(!selected.shell_enabled);
        assert_eq!(json!(saved), before);
        assert!(apply_start_options(&mut saved, BridgeChannel::GptChat, &options).is_err());
    }
}
