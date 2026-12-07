use super::*;

pub(super) fn start_bridge_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    mut config: StartConfig,
    channel: Option<BridgeChannel>,
) -> Result<u16, String> {
    if crate::privilege::current_process_is_elevated().unwrap_or(true) {
        return Err("请以普通 Windows 用户启动 WeBridge".into());
    }
    let mut channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let selected: &[_] = match channel {
        Some(BridgeChannel::Web) => &[BridgeChannel::Web],
        Some(BridgeChannel::Local) => &[BridgeChannel::Local],
        Some(BridgeChannel::DeepSeek) => &[BridgeChannel::DeepSeek],
        None if config.tunnel_mode == TunnelMode::Local => &[BridgeChannel::Local],
        None => &[BridgeChannel::Local, BridgeChannel::Web],
    };
    for &channel in selected {
        let slot = channels.get_mut(channel);
        if slot.active().is_some() {
            return Err(format!("请先停止{}", channel.label()));
        }
        slot.running.take();
    }

    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "无法定位应用数据目录")?;
    let cfg_path = app_data_dir.join(CONFIG_FILE_NAME);
    let mut saved = load_saved_config(&cfg_path);
    config.apply_shared_settings(&mut saved);
    saved.presets = validate_presets(saved.presets).unwrap_or_default();

    let mut started = Vec::new();
    for &channel in selected {
        let (folder, permission, shell_enabled, shell_auto) = match channel {
            BridgeChannel::Web => {
                saved.auto_start = config.auto_start;
                saved.tailscale_engine = config.tailscale_engine;
                if config.tailscale_engine == TailscaleEngine::Embedded {
                    config.tailscale_hostname =
                        tunnel::validate_hostname(&config.tailscale_hostname)?;
                }
                saved.tailscale_hostname = config.tailscale_hostname.clone();
                saved.permission_level = config.permission_level;
                let shell_enabled = config.shell_enabled.unwrap_or(saved.shell_enabled);
                let shell_auto = saved.shell_auto_approve
                    && config.shell_auto_approve.unwrap_or(true)
                    && shell_enabled
                    && config.permission_level == PermissionLevel::DirectReadWrite;
                saved.shell_enabled = shell_enabled;
                saved.shell_auto_approve = shell_auto;
                (config.folder.trim(), config.permission_level, shell_enabled, shell_auto)
            }
            BridgeChannel::Local => {
                let folder = config
                    .local_folder
                    .as_deref()
                    .unwrap_or(&config.folder)
                    .trim();
                let permission = config
                    .local_permission_level
                    .unwrap_or(config.permission_level);
                let shell_enabled = config.local_shell_enabled.or(saved.local_shell_enabled).unwrap_or(true);
                let shell_auto = saved.local_shell_auto_approve.unwrap_or(false)
                    && config.local_shell_auto_approve.unwrap_or(true)
                    && shell_enabled
                    && permission == PermissionLevel::DirectReadWrite;
                saved.local_permission_level = Some(permission);
                saved.local_shell_enabled = Some(shell_enabled);
                saved.local_shell_auto_approve = Some(shell_auto);
                saved.local_auto_start = Some(config.local_auto_start.unwrap_or(false));
                saved.extension_origin =
                    loopback::validate_extension_origin(config.extension_origin.as_deref())?;
                saved.local_port = config.local_port;
                (folder, permission, shell_enabled, shell_auto)
            }
            BridgeChannel::DeepSeek => {
                let folder = config.deepseek_folder.as_deref().unwrap_or(&config.folder).trim();
                let permission = config.deepseek_permission_level.unwrap_or(config.permission_level);
                let shell_enabled = config.deepseek_shell_enabled.or(saved.deepseek_shell_enabled).unwrap_or(true);
                let shell_auto = saved.deepseek_shell_auto_approve.unwrap_or(false)
                    && config.deepseek_shell_auto_approve.unwrap_or(true)
                    && shell_enabled
                    && permission == PermissionLevel::DirectReadWrite;
                saved.deepseek_folder = Some(folder.to_owned());
                saved.deepseek_permission_level = Some(permission);
                saved.deepseek_shell_enabled = Some(shell_enabled);
                saved.deepseek_shell_auto_approve = Some(shell_auto);
                saved.deepseek_auto_start = Some(config.deepseek_auto_start.unwrap_or(false));
                saved.deepseek_extension_origin = loopback::validate_extension_origin(config.deepseek_extension_origin.as_deref())?;
                saved.deepseek_port = config.deepseek_port;
                (folder, permission, shell_enabled, shell_auto)
            }
        };
        let workspace = open_workspace(folder)?;
        let port_hint = match channel {
            BridgeChannel::Web => saved
                .preferred_port
                .filter(|port| *port != saved.local_port)
                .unwrap_or(0),
            BridgeChannel::Local => saved.local_port,
            BridgeChannel::DeepSeek => saved.deepseek_port,
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port_hint))
            .or_else(|err| match channel {
                BridgeChannel::Web if port_hint != 0 => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)),
                _ => Err(err),
            })
            .map_err(|_| format!("{}端口 {port_hint} 无法绑定", channel.label()))?;
        let port = listener
            .local_addr()
            .map_err(|_| "无法读取监听端口")?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|_| "无法初始化监听")?;
        let logs = Arc::clone(&channels.get(channel).logs);
        let (endpoint, store) = match channel {
            BridgeChannel::Web => {
                let launch = match saved.tailscale_engine {
                    TailscaleEngine::System => TailscaleLaunch::System,
                    TailscaleEngine::Embedded => {
                        let auth_key = config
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
                saved.preferred_port = Some(port);
                let tunnel_logs = Arc::clone(&logs);
                let tunnel_app = app.clone();
                let tunnel = TunnelHandle::start(
                    launch,
                    port,
                    Arc::new(move |msg| {
                        push_log(&tunnel_logs, msg);
                        notify_ui(Some(&tunnel_app), false);
                    }),
                );
                let auth = BuiltinOAuth::load_or_new(app_data_dir.join(OAUTH_STORE_FILE_NAME));
                (Endpoint::Web { auth, tunnel }, WEB_SESSION_STORE)
            }
            BridgeChannel::Local => {
                let access = loopback::Access::load(saved.extension_origin.clone())?;
                (Endpoint::Local { access }, LOCAL_SESSION_STORE)
            }
            BridgeChannel::DeepSeek => {
                let access = loopback::Access::load_deepseek(saved.deepseek_extension_origin.clone())?;
                (Endpoint::Local { access }, DEEPSEEK_SESSION_STORE)
            }
        };
        let mut gateway = Gateway::with_session_store(
            workspace.fs,
            permission,
            saved.allow_list_files,
            Some(app_data_dir.join(store)),
        );
        gateway.set_workspace_root(workspace.root);
        gateway.set_presets(saved.presets.clone());
        gateway.set_shell_enabled(shell_enabled);
        gateway.set_shell_auto_approve(shell_auto);

        let worker_app = app.clone();
        let wake_on_approval = saved.wake_on_approval;
        let notify = Arc::new(move |wake| notify_ui(Some(&worker_app), wake && wake_on_approval));
        let running = start_listener(
            listener,
            port,
            folder.to_owned(),
            gateway,
            endpoint,
            logs,
            notify,
        )?;
        saved.set_workspace(channel, folder);
        started.push((channel, running));
    }

    saved.tunnel_mode = if selected.contains(&BridgeChannel::Web) {
        TunnelMode::Tailscale
    } else {
        TunnelMode::Local
    };
    write_saved_config(&cfg_path, &saved)?;
    let port = started.last().ok_or("未选择桥接通道")?.1.port;
    for (channel, mut running) in started {
        let slot = channels.get_mut(channel);
        push_log(
            &slot.logs,
            &format!("已动动{}监听 127.0.0.1:{}", channel.label(), running.port),
        );
        running.activate();
        slot.running = Some(running);
    }
    notify_ui(Some(app), false);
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
            let active_conns = Arc::new(AtomicUsize::new(0));
            while !worker_stop.load(Ordering::Acquire) {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20));
                        continue;
                    }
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
                if active_conns.load(Ordering::Acquire) >= MAX_CONCURRENT_CONNS {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                    let _ = HttpReply::empty("503 Service Unavailable").send(&mut stream);
                    continue;
                }
                if stream.set_nonblocking(false).is_err()
                    || stream
                        .set_read_timeout(Some(Duration::from_secs(15)))
                        .is_err()
                    || stream
                        .set_write_timeout(Some(Duration::from_secs(15)))
                        .is_err()
                {
                    continue;
                }
                active_conns.fetch_add(1, Ordering::AcqRel);
                let guard = ConnGuard(Arc::clone(&active_conns));
                let gw = Arc::clone(&worker_gateway);
                let endpoint = Arc::clone(&worker_endpoint);
                let logs = Arc::clone(&logs);
                let stop = Arc::clone(&worker_stop);
                let notify = Arc::clone(&notify);
                let _ = thread::Builder::new()
                    .name("gemini-mcp-connection".into())
                    .spawn(move || {
                        let _conn_guard = guard;
                        let (auth, public_base, local) = match endpoint.as_ref() {
                            Endpoint::Web { auth, tunnel } => {
                                (Some(auth), tunnel.public_base_url(), None)
                            }
                            Endpoint::Local { access } => (None, None, Some(access)),
                        };
                        let on_new = |_: &str| notify(true);
                        let on_log = |msg: &str| push_log(&logs, msg);
                        let on_command = |msg: &str, details: CommandDetails| {
                            push_log_entry(&logs, msg, details);
                        };
                        let reply = match read_request(&mut stream) {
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
            }
        })
        .map_err(|_| "无法动动桥接监听")?;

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
    let saved = load_saved_config(&cfg_path);
    let Some(state) = app.try_state::<WebBridgeState>() else {
        return;
    };
    for (channel, enabled) in [
        // Keep AI Studio loopback opt-in on startup even when Web auto-start is enabled.
        (BridgeChannel::Local, saved.local_auto_start == Some(true)),
        (BridgeChannel::DeepSeek, saved.deepseek_auto_start == Some(true)),
        (BridgeChannel::Web, saved.auto_start),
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
        push_log(&logs, &format!("正在自动动动{}", channel.label()));
        if let Err(error) =
            start_bridge_inner(app, &state, StartConfig::from_saved(&saved), Some(channel))
        {
            push_log(&logs, &format!("自动动动失败：{error}"));
            notify_ui(Some(app), false);
        }
    }
}
