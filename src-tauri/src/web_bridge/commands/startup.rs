use super::*;
use std::{io::{self, Read}, net::{Shutdown, TcpStream}, time::Instant};

const CONNECTION_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECTION_IO_SLICE: Duration = Duration::from_millis(250);
const CONNECTION_IDLE_TIMEOUT: Duration = Duration::from_secs(15);

// Windows does not reliably interrupt a pending blocking recv via shutdown on
// a duplicated socket. Keep the original inactivity timeout, but check the
// stop flag between bounded read slices.
struct CancellableRead<'a> {
    stream: &'a mut TcpStream,
    stop: &'a AtomicBool,
}

impl Read for CancellableRead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let deadline = Instant::now() + CONNECTION_IDLE_TIMEOUT;
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "bridge stopped"));
            }
            match self.stream.read(buf) {
                Err(error) if matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) && Instant::now() < deadline => continue,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => return result,
            }
        }
    }
}


struct ConnectionWorker {
    stream: Arc<Mutex<Option<TcpStream>>>,
    handle: thread::JoinHandle<()>,
}

struct ConnectionSocket(Arc<Mutex<Option<TcpStream>>>);
impl Drop for ConnectionSocket {
    fn drop(&mut self) {
        if let Ok(mut control) = self.0.lock() {
            if let Some(stream) = control.take() { let _ = stream.shutdown(Shutdown::Both); }
        }
    }
}

fn reap_connections(workers: &mut Vec<ConnectionWorker>) {
    let mut i = 0;
    while i < workers.len() {
        if workers[i].handle.is_finished() {
            let worker = workers.swap_remove(i);
            let _ = worker.handle.join();
        } else {
            i += 1;
        }
    }
}

fn drain_connections(workers: &mut Vec<ConnectionWorker>) -> usize {
    for worker in workers.iter() {
        if let Ok(control) = worker.stream.lock() {
            if let Some(stream) = control.as_ref() { let _ = stream.shutdown(Shutdown::Both); }
        }
    }
    let deadline = Instant::now() + CONNECTION_DRAIN_TIMEOUT;
    loop {
        reap_connections(workers);
        if workers.is_empty() || Instant::now() >= deadline { break; }
        thread::sleep(Duration::from_millis(10));
    }
    // A filesystem/OS call may be uninterruptible. The runtime is already stopped,
    // callbacks are suppressed, and remaining handles are released at the deadline.
    workers.len()
}

pub(in crate::web_bridge) fn start_bridge_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    channel: BridgeChannel,
    mut options: super::super::matrix::ChannelStartOptions,
) -> Result<u16, String> {
    if crate::app::current_process_is_elevated().unwrap_or(true) {
        return Err("请以普通 Windows 用户启动 WeBridge".into());
    }
    let retired = {
        let mut channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
        if channels.get(channel).active().is_some() {
            return Err(format!("请先停止{}", channel.label()));
        }
        channels.detach(Some(channel))
    };
    drop(retired);
    let mut channels = state.0.lock().map_err(|_| "无法读取服务状态")?;

    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "无法定位应用数据目录")?;
    let cfg_path = app_data_dir.join(CONFIG_FILE_NAME);
    let mut saved = load_saved_config(&cfg_path)?;
    let mut independent = super::super::matrix::apply_start_options(&mut saved, channel, &options)?;
    saved.presets = validate_presets(saved.presets).unwrap_or_default();
    let folder = independent.effective_workspace(&saved.global_defaults)
        .ok_or("请选择一个有效的本地工作目录")?;
    let workspace = open_workspace(&folder)?;
    let permission = independent.permission_level;
    let shell_enabled = independent.shell_enabled;
    let shell_auto = independent.shell_auto_approve;
    let port_hint = independent.bind_port.unwrap_or(0);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port_hint))
        .map_err(|_| format!("{}端口 {port_hint} 无法绑定", channel.label()))?;
    let port = listener
        .local_addr()
        .map_err(|_| "无法读取监听端口")?
        .port();
    let logs = Arc::clone(&channels.get(channel).logs);
    let (endpoint, store) = match channel {
        BridgeChannel::Web => {
            let launch = match saved.tailscale_engine {
                TailscaleEngine::System => TailscaleLaunch::System,
                TailscaleEngine::Embedded => {
                    let auth_key = options
                        .tailscale_auth_key
                        .take()
                        .map(|value| value.trim().to_owned())
                        .filter(|value| !value.is_empty())
                        .map(|value| {
                            if value.len() > 512 || value.chars().any(char::is_whitespace) {
                                return Err("Tailscale Auth Key 格式无效");
                            }
                            SecretString::new(value).map_err(|_| "Tailscale Auth Key 格式无效")
                        })
                        .transpose()?;
                    TailscaleLaunch::Embedded {
                        state_dir: tailscale_state_path(app)?,
                        hostname: saved.tailscale_hostname.clone(),
                        auth_key,
                    }
                }
            };
            let tunnel_logs = Arc::clone(&logs);
            let tunnel_app = app.clone();
            let tunnel = TunnelHandle::start(
                launch,
                port,
                Arc::new(move |msg| {
                    push_log(&tunnel_logs, msg);
                    super::super::matrix::notify_channel(&tunnel_app, BridgeChannel::Web, false);
                }),
            );
            let auth = BuiltinOAuth::load_or_new(app_data_dir.join(OAUTH_STORE_FILE_NAME));
            (Endpoint::Web { auth: Box::new(auth), tunnel }, WEB_SESSION_STORE)
        }
        BridgeChannel::Local => {
            let access = loopback::Access::load(independent.extension_origin.clone())?;
            (Endpoint::Local { access, tunnel: None }, LOCAL_SESSION_STORE)
        }
        BridgeChannel::DeepSeek => {
            let access = loopback::Access::load_deepseek(independent.extension_origin.clone())?;
            (Endpoint::Local { access, tunnel: None }, DEEPSEEK_SESSION_STORE)
        }
        BridgeChannel::GptChat => {
            let access = loopback::Access::load_gpt_chat()?;
            let tunnel_logs = Arc::clone(&logs);
            let tunnel_app = app.clone();
            let tunnel = Arc::new(super::super::openai_tunnel::GptTunnelHandle::start(
                independent.tunnel_id.as_deref(),
                port,
                access.bearer_token(),
                Arc::new(move |msg| {
                    push_log(&tunnel_logs, msg);
                    super::super::matrix::notify_channel(&tunnel_app, BridgeChannel::GptChat, false);
                }),
            ));
            (Endpoint::Local { access, tunnel: Some(tunnel) }, super::super::GPT_SESSION_STORE)
        }
    };
    let mut gateway = Gateway::with_session_store(
        workspace.fs,
        permission,
        saved.allow_list_files,
        Some(app_data_dir.join(store)),
    );
    gateway.set_workspace_root(workspace.root);
    let task_identity = match &endpoint {
        Endpoint::Web { .. } => "builtin-oauth".to_owned(),
        Endpoint::Local { access, .. } => super::super::oauth::sha256_hex(&format!(
            "loopback\\n{}\\n{}\\n{}", access.bearer_token(),
            independent.extension_origin.as_deref().unwrap_or(""),
            independent.tunnel_id.as_deref().unwrap_or(""))),
    };
    gateway.configure_task_archive(app_data_dir.join(format!("{store}.tasks")), task_identity);
    gateway.set_presets(saved.presets.clone());
    gateway.set_shell_enabled(shell_enabled);
    gateway.set_shell_auto_approve(shell_auto);

    let worker_app = app.clone();
    let wake_on_approval = Arc::clone(&state.2);
    let notify = Arc::new(move |wake| {
        super::super::matrix::notify_channel(&worker_app, channel, wake && wake_on_approval.load(Ordering::Acquire));
    });
    let running = start_listener(
        listener,
        port,
        folder.clone(),
        gateway,
        endpoint,
        logs,
        notify,
    )?;
    if saved.remember_folders() && !independent.follow_global_workspace && independent.workspace_path.is_some() {
        record_recent_folder(&mut saved, &folder);
    }
    independent.enabled = true;
    saved.replace_channel(channel, independent);
    if channel == BridgeChannel::Web {
        saved.tunnel_mode = TunnelMode::Tailscale;
    } else if channel == BridgeChannel::Local {
        saved.tunnel_mode = TunnelMode::Local;
    }
    write_saved_config(&cfg_path, &saved)?;
    state.2.store(saved.wake_on_approval, Ordering::Release);
    let mut running = running;
    let slot = channels.get_mut(channel);
    push_log(&slot.logs, &format!("已启动{}监听 127.0.0.1:{}", channel.label(), running.port));
    running.activate();
    slot.error = None;
    slot.running = Some(running);
    Ok(port)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn start_listener(
    listener: TcpListener,
    port: u16,
    folder: String,
    gateway: Gateway,
    endpoint: Endpoint,
    logs: Logs,
    notify: Arc<dyn Fn(bool) + Send + Sync>,
) -> Result<Running, String> {
    listener.set_nonblocking(false).map_err(|_| "无法初始化监听")?;
    let gateway = Arc::new(Mutex::new(gateway));
    let endpoint = Arc::new(endpoint);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_gateway = Arc::clone(&gateway);
    let worker_endpoint = Arc::clone(&endpoint);
    let worker_stop = Arc::clone(&stop);
    let (ready, wait_for_config) = std::sync::mpsc::channel();
    let listener_worker = thread::Builder::new()
        .name("gemini-mcp-listener".into())
        .spawn(move || {
            if wait_for_config.recv().is_err() {
                return;
            }
            let mut workers: Vec<ConnectionWorker> = Vec::new();
            while !worker_stop.load(Ordering::Acquire) {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        worker_stop.store(true, Ordering::Release);
                        if let Ok(gateway) = worker_gateway.lock() {
                            gateway.stop_tasks();
                        }
                        push_log(&logs, &format!("本地桥接监听已停止：{error}"));
                        notify(false);
                        break;
                    }
                };
                if worker_stop.load(Ordering::Acquire) {
                    break;
                }
                reap_connections(&mut workers);
                if workers.len() >= MAX_CONCURRENT_CONNS {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                    let _ = HttpReply::empty("503 Service Unavailable").send(&mut stream);
                    continue;
                }
                if stream.set_nonblocking(false).is_err()
                    || stream
                        .set_read_timeout(Some(CONNECTION_IO_SLICE))
                        .is_err()
                    || stream
                        .set_write_timeout(Some(Duration::from_secs(15)))
                        .is_err()
                {
                    continue;
                }
                let Ok(control_stream) = stream.try_clone() else { continue; };
                let control_stream = Arc::new(Mutex::new(Some(control_stream)));
                let socket_guard = ConnectionSocket(Arc::clone(&control_stream));
                let gw = Arc::clone(&worker_gateway);
                let endpoint = Arc::clone(&worker_endpoint);
                let logs = Arc::clone(&logs);
                let stop = Arc::clone(&worker_stop);
                let notify = Arc::clone(&notify);
                let worker = thread::Builder::new()
                    .name("gemini-mcp-connection".into())
                    .spawn(move || {
                        let _socket_guard = socket_guard;
                        let (auth, public_base, local) = match endpoint.as_ref() {
                            Endpoint::Web { auth, tunnel } => {
                                (Some(auth.as_ref()), tunnel.public_base_url(), None)
                            }
                            Endpoint::Local { access, .. } => (None, None, Some(access)),
                        };
                        let on_new = |_: &str| { if !stop.load(Ordering::Acquire) { notify(true); } };
                        let on_log = |msg: &str| {
                            if !stop.load(Ordering::Acquire) { push_log(&logs, msg); notify(false); }
                        };
                        let on_command = |msg: &str, details: CommandDetails| {
                            if !stop.load(Ordering::Acquire) { push_log_entry(&logs, msg, details); }
                        };
                        let reply = match read_request(&mut CancellableRead { stream: &mut stream, stop: &stop }) {
                            Ok(req) if !stop.load(Ordering::Acquire) => handle_request(
                                req,
                                &gw,
                                auth,
                                port,
                                public_base.as_deref(),
                                local,
                                &on_new,
                                &on_new,
                                &on_log,
                                &on_command,
                                &stop,
                            ),
                            _ => HttpReply::empty("400 Bad Request"),
                        };
                        if !stop.load(Ordering::Acquire) {
                            let _ = reply.send(&mut stream);
                        }
                    });
                if let Ok(handle) = worker { workers.push(ConnectionWorker { stream: control_stream, handle }); }
            }
            let remaining = drain_connections(&mut workers);
            if remaining != 0 { push_log(&logs, &format!("{remaining} 个连接仍在等待系统调用返回")); }
        })
        .map_err(|_| "无法启动桥接监听")?;

    Ok(Running {
        gateway,
        endpoint,
        listener_worker: Some(listener_worker),
        ready: Some(ready),
        stop,
        port,
        folder,
    })
}

pub(crate) fn auto_start_if_configured(app: &AppHandle) {
    let Ok(cfg_path) = config_file_path(app) else {
        return;
    };
    let Some(state) = app.try_state::<WebBridgeState>() else {
        return;
    };
    let Ok(_lifecycle) = state.lock_lifecycle() else { return; };
    let saved = match load_saved_config(&cfg_path) {
        Ok(saved) => saved,
        Err(error) => {
            if let Ok(mut channels) = state.0.lock() {
                for id in BridgeChannel::ALL { channels.get_mut(id).error = Some(error.clone()); }
            }
            notify_ui(Some(app), false);
            return;
        }
    };
    for (channel, enabled) in [
        // Keep AI Studio loopback opt-in on startup even when Web auto-start is enabled.
        (BridgeChannel::Local, saved.channel_config(BridgeChannel::Local).autostart),
        (BridgeChannel::DeepSeek, saved.channel_config(BridgeChannel::DeepSeek).autostart),
        (BridgeChannel::GptChat, saved.channel_config(BridgeChannel::GptChat).autostart),
        (BridgeChannel::Web, saved.channel_config(BridgeChannel::Web).autostart),
    ] {
        if !enabled {
            continue;
        }
        let Ok(logs) = state
            .0
            .lock()
            .map(|channels| Arc::clone(&channels.get(channel).logs))
        else {
            continue;
        };
        push_log(&logs, &format!("正在自动启动{}", channel.label()));
        if let Err(error) =
            start_bridge_inner(app, &state, channel, super::super::matrix::ChannelStartOptions::default())
        {
            push_log(&logs, &format!("自动启动失败：{error}"));
            if let Ok(mut channels) = state.0.lock() {
                let slot = channels.get_mut(channel);
                if slot.active().is_none() { slot.error = Some(error); }
            }
        }
        super::super::matrix::notify_channel(app, channel, false);
    }
}
