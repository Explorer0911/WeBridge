use super::*;

pub(super) fn serve(listener: TcpListener, context: ServeContext) -> AgentFacade<CodingToolsRuntimeAdapter> {
    let ServeContext {
        authenticator,
        guard,
        public_policy,
        cancellation,
        control_plane,
        policy_state,
        workspace_observation,
        observed_workspace,
        current_task,
        privileged,
        shutdown,
    } = context;
    let requests = control_plane.requests();
    let executions = control_plane.executions();
    let tasks = control_plane.tasks();
    let scheduler = control_plane.scheduler();
    let sessions = control_plane.sessions();
    let session_reaper = control_plane.session_reaper(MCP_SESSION_TTL_MS);
    let stopping = Arc::new(AtomicBool::new(false));
    let mut workers = Vec::<JoinHandle<()>>::new();
    let mut next_session_reap = Instant::now();
    let mut next_execution_observation = Instant::now();
    loop {
        if shutdown.try_recv().is_ok() {
            stopping.store(true, Ordering::Release);
            break;
        }
        if Instant::now() >= next_session_reap {
            // Reap abandoned sessions using the original guard lifecycle.
            for expired in session_reaper.reap_expired() {
                settle_closed_session(
                    &expired,
                    &requests,
                    &scheduler,
                    &tasks,
                    &executions,
                    &cancellation,
                    privileged.as_ref(),
                );
            }
            let _ = executions.reap_stale(unix_time_ms());
            next_session_reap = Instant::now() + Duration::from_secs(30);
        }
        let observation_now = Instant::now();
        if !executions.running().is_empty()
            && next_execution_observation > observation_now + Duration::from_secs(1)
        {
            // A command can be accepted just after the idle observer selected
            // its long interval. Running registry state is the authoritative
            // wake signal; do not leave a new detached execution unobserved for
            // the full idle interval.
            next_execution_observation = observation_now;
        }
        if observation_now >= next_execution_observation {
            if let Ok(mut facade) = guard.try_lock() {
                if facade.reap_command_sessions().is_err() {
                    stopping.store(true, Ordering::Release);
                    break;
                }
            }
            let running = executions.running();
            next_execution_observation = Instant::now()
                + if running.is_empty() {
                    Duration::from_secs(30)
                } else if running
                    .iter()
                    .any(|execution| execution.owner_session.is_some())
                {
                    Duration::from_secs(1)
                } else {
                    Duration::from_secs(10)
                };
        }
        let mut index = 0;
        while index < workers.len() {
            if workers[index].is_finished() {
                let worker = workers.swap_remove(index);
                let _ = worker.join();
            } else {
                index += 1;
            }
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                if workers.len() >= MAX_CONNECTION_WORKERS {
                    let _ = write_mcp_http_error(
                        &mut stream,
                        503,
                        mcp_unavailable("connection_capacity"),
                        None,
                    );
                    continue;
                }
                let worker_guard = Arc::clone(&guard);
                let worker_authenticator = authenticator.clone();
                let worker_policy = Arc::clone(&public_policy);
                let worker_policy_state = policy_state.clone();
                let worker_observation = Arc::clone(&workspace_observation);
                let worker_workspace = observed_workspace.clone();
                let worker_task = current_task.clone();
                let worker_executions = executions.clone();
                let worker_tasks = tasks.clone();
                let worker_scheduler = scheduler.clone();
                let worker_sessions = sessions.clone();
                let worker_requests = requests.clone();
                let worker_privileged = privileged.as_ref().map(Arc::clone);
                let worker_stopping = Arc::clone(&stopping);
                let worker_cancellation = cancellation.clone();
                let mut spawn_failure_stream = stream.try_clone().ok();
                match thread::Builder::new()
                    .name("webridge-mcp-policy-request".into())
                    .spawn(move || {
                        let context = ConnectionContext {
                            authenticator: &worker_authenticator,
                            guard: &worker_guard,
                            public_policy: &worker_policy,
                            cancellation: &worker_cancellation,
                            policy_state: &worker_policy_state,
                            workspace_observation: &worker_observation,
                            observed_workspace: &worker_workspace,
                            current_task: &worker_task,
                            executions: &worker_executions,
                            tasks: &worker_tasks,
                            scheduler: &worker_scheduler,
                            sessions: &worker_sessions,
                            requests: &worker_requests,
                            privileged: worker_privileged.as_ref(),
                            stopping: &worker_stopping,
                        };
                        if handle_connection(stream, context).is_err() {
                            eprintln!(
                                "[webridge-mcp] connection closed before response completed"
                            );
                        }
                    }) {
                    Ok(worker) => workers.push(worker),
                    Err(_) => {
                        if let Some(stream) = spawn_failure_stream.as_mut() {
                            let _ = write_mcp_http_error(
                                stream,
                                503,
                                mcp_unavailable("connection_worker_unavailable"),
                                None,
                            );
                        }
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_IDLE);
            }
            Err(_) => break,
        }
    }
    for task_id in scheduler.close() {
        let _ = tasks.finish(&task_id, TerminalOutcome::Cancelled);
    }
    for _ in 0..3 {
        let active = requests.all();
        if active.is_empty() {
            break;
        }
        for request in &active {
            if let Some(request) = requests.request_cancellation(&request.key) {
                let _ = cancel_registered_request(
                    &request,
                    &cancellation,
                    privileged.as_ref(),
                    &scheduler,
                    &tasks,
                );
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    for worker in workers {
        let _ = worker.join();
    }
    let guard = Arc::try_unwrap(guard)
        .unwrap_or_else(|_| panic!("policy enforcement guard still shared after worker shutdown"));
    guard
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(in crate::mcp) fn settle_closed_session(
    session: &SessionRecord,
    requests: &RequestRegistry,
    scheduler: &Scheduler,
    tasks: &TaskRegistry,
    executions: &ExecutionRegistry,
    cancellation: &McpCancellationClient,
    privileged: Option<&Arc<dyn PrivilegedExecution>>,
) {
    for request in requests.owned_by(&session.id) {
        if let Some(request) = requests.request_cancellation(&request.key) {
            let _ = cancel_registered_request(&request, cancellation, privileged, scheduler, tasks);
        }
    }
    for task_id in scheduler.cancel_queued_by_session(&session.id) {
        let _ = tasks.finish(&task_id, TerminalOutcome::Cancelled);
    }
    let _ = executions.orphan_owned_by(&session.id);
}

pub(in crate::mcp) fn configure_accepted_stream(stream: &TcpStream) -> Result<(), ()> {
    // Windows accepted sockets inherit the listener's non-blocking mode. A
    // connect can reach accept before its first HTTP bytes, so leaving that
    // mode enabled turns ordinary network scheduling into a false disconnect.
    stream.set_nonblocking(false).map_err(|_| ())?;
    stream
        .set_read_timeout(Some(CONNECTION_TIMEOUT))
        .map_err(|_| ())?;
    stream
        .set_write_timeout(Some(CONNECTION_TIMEOUT))
        .map_err(|_| ())
}
