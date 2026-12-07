use super::*;

struct SessionRequestLease {
    sessions: SessionRegistry,
    owner: McpSessionId,
    request: RequestKey,
}

impl SessionRequestLease {
    fn new(sessions: SessionRegistry, owner: McpSessionId, request: RequestKey) -> Self {
        let _ = sessions.add_request(&owner, request.clone());
        Self {
            sessions,
            owner,
            request,
        }
    }
}

impl Drop for SessionRequestLease {
    fn drop(&mut self) {
        let _ = self.sessions.remove_request(&self.owner, &self.request);
    }
}

pub(in crate::mcp) fn handle_connection(
    mut stream: TcpStream,
    context: ConnectionContext<'_>,
) -> Result<(), ()> {
    let ConnectionContext {
        authenticator,
        guard,
        public_policy,
        cancellation,
        policy_state,
        workspace_observation,
        observed_workspace,
        current_task,
        executions,
        tasks,
        scheduler,
        sessions,
        requests,
        privileged,
        stopping,
    } = context;
    configure_accepted_stream(&stream)?;
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(error) if !error.respond => return Ok(()),
        Err(error) => return write_http_diagnostic_error(&mut stream, error),
    };

    const SESSION_PREFIX: &str = "lb-mcp-session-";
    if !authenticator.authenticate(request.header("authorization")) {
        return write_mcp_http_error(
            &mut stream,
            401,
            mcp_invalid("client_authentication_required"),
            None,
        );
    }
    if request
        .header("mcp-session-id")
        .is_some_and(|id| !id.starts_with(SESSION_PREFIX))
    {
        return write_mcp_http_error(&mut stream, 404, mcp_unavailable("session_not_found"), None);
    }

    if request.path != "/mcp" {
        return write_mcp_http_error(&mut stream, 404, mcp_invalid("endpoint_not_found"), None);
    }
    if request.method == "DELETE" {
        let Some(session) = request.header("mcp-session-id") else {
            return write_mcp_http_error(
                &mut stream,
                400,
                mcp_invalid("session_id_required"),
                None,
            );
        };
        let session_id = McpSessionId::new(session);
        if let Some(closed) = sessions.close_and_remove(&session_id) {
            settle_closed_session(
                &closed,
                requests,
                scheduler,
                tasks,
                executions,
                cancellation,
                privileged,
            );
            return write_empty(&mut stream, 204, None);
        }
        return write_mcp_http_error(&mut stream, 404, mcp_unavailable("session_not_found"), None);
    }
    if request.method == "GET" {
        let Some(session) = request.header("mcp-session-id") else {
            return write_mcp_http_error(
                &mut stream,
                400,
                mcp_invalid("session_id_required"),
                None,
            );
        };
        let current_signature = stable_tool_catalog_signature();
        let session_id = McpSessionId::new(session);
        let Some(stored) = sessions.get(&session_id) else {
            return write_mcp_http_error(
                &mut stream,
                404,
                mcp_unavailable("session_not_found"),
                None,
            );
        };
        if request
            .header("mcp-protocol-version")
            .is_some_and(|version| version != stored.protocol)
        {
            return write_mcp_http_error(
                &mut stream,
                400,
                mcp_invalid("protocol_version_mismatch"),
                Some(session),
            );
        }
        let pending = sessions
            .update(&session_id, |stored| {
                if stored.tool_catalog_signature != current_signature {
                    stored.tool_catalog_signature = current_signature;
                    stored.tools_list_changed_pending = true;
                }
                let pending = stored.tools_list_changed_pending;
                stored.tools_list_changed_pending = false;
                pending
            })
            .unwrap_or(false);
        if pending {
            return write_sse_notification(
                &mut stream,
                &json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"}),
                session,
            );
        }
        return write_empty(&mut stream, 204, Some(session));
    }
    if request.method != "POST" {
        return write_mcp_http_error(&mut stream, 405, mcp_invalid("method_not_allowed"), None);
    }

    let payload: Value = match serde_json::from_slice(&request.body) {
        Ok(payload) => payload,
        Err(_) => return write_rpc_error(&mut stream, Value::Null, -32700, "Parse error", None),
    };
    if payload.is_array() {
        return write_rpc_error(
            &mut stream,
            Value::Null,
            -32600,
            "Batch requests are not supported",
            None,
        );
    }
    let Some(object) = payload.as_object() else {
        return write_rpc_error(&mut stream, Value::Null, -32600, "Invalid Request", None);
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return write_rpc_error(
            &mut stream,
            request_id(object),
            -32600,
            "Invalid Request",
            None,
        );
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return write_rpc_error(
            &mut stream,
            request_id(object),
            -32600,
            "Invalid Request",
            None,
        );
    };
    let id = request_id(object);

    if method == "initialize" {
        if request.header("mcp-session-id").is_some() {
            return write_rpc_error(
                &mut stream,
                id,
                -32600,
                "initialize must not include Mcp-Session-Id",
                None,
            );
        }
        for expired in SessionReaper::new(sessions.clone(), MCP_SESSION_TTL_MS).reap_expired() {
            settle_closed_session(
                &expired,
                requests,
                scheduler,
                tasks,
                executions,
                cancellation,
                privileged,
            );
        }
        let protocol = object
            .get("params")
            .and_then(Value::as_object)
            .and_then(|params| params.get("protocolVersion"))
            .and_then(Value::as_str);
        let Some(protocol) = protocol.filter(|value| {
            *value == CURRENT_PROTOCOL_VERSION || *value == COMPATIBLE_PROTOCOL_VERSION
        }) else {
            return write_rpc_error(
                &mut stream,
                id,
                -32602,
                "Unsupported MCP protocol version",
                None,
            );
        };
        let tool_catalog_signature = stable_tool_catalog_signature();
        let session = McpSessionId::new(crate::security::random_prefixed_id(SESSION_PREFIX));
        match sessions.insert_bounded(
            SessionRecord::new(
                session.clone(),
                protocol.to_string(),
                tool_catalog_signature,
            ),
            MAX_DOWNSTREAM_MCP_SESSIONS,
        ) {
            Ok(()) => {}
            Err(SessionInsertError::Capacity) => {
                return write_mcp_http_error(
                    &mut stream,
                    503,
                    mcp_unavailable("session_capacity"),
                    None,
                );
            }
            Err(SessionInsertError::AlreadyExists) => {
                return write_mcp_http_error(
                    &mut stream,
                    503,
                    mcp_unavailable("session_identity_collision"),
                    None,
                );
            }
        }
        return write_rpc_result(
            &mut stream,
            id,
            json!({
                "protocolVersion": protocol,
                "capabilities": {"tools": {"listChanged": true}},
                "serverInfo": {"name": "webridge-mcp-guard", "version": format!("{}+api{}", env!("CARGO_PKG_VERSION"), AGENT_API_REVISION)}
            }),
            Some(session.as_str()),
        );
    }

    if method == "ping" && request.header("mcp-session-id").is_none() && !id.is_null() {
        return write_rpc_result(&mut stream, id, json!({}), None);
    }

    let Some(session) = request.header("mcp-session-id") else {
        return write_rpc_error(&mut stream, id, -32600, "Mcp-Session-Id is required", None);
    };
    let session_id = McpSessionId::new(session);
    let stored_session = sessions.get(&session_id);
    let Some(stored_session) = stored_session else {
        return write_mcp_http_error(&mut stream, 404, mcp_unavailable("session_not_found"), None);
    };
    let current_signature = stable_tool_catalog_signature();
    if stored_session.tool_catalog_signature != current_signature {
        let _ = sessions.update(&session_id, |stored| {
            stored.tool_catalog_signature = current_signature;
            stored.tools_list_changed_pending = true;
        });
    }
    if request
        .header("mcp-protocol-version")
        .is_some_and(|version| version != stored_session.protocol)
    {
        return write_rpc_error(
            &mut stream,
            id,
            -32600,
            "MCP protocol version mismatch",
            Some(session),
        );
    }
    let _ = sessions.update(&session_id, |_| ());

    if id.is_null() {
        if method == "notifications/cancelled" {
            if let Some(request_id) = object
                .get("params")
                .and_then(Value::as_object)
                .and_then(|params| params.get("requestId"))
                .and_then(rpc_request_id_from_json)
            {
                if let Some(active) =
                    registered_request_for_transport_cancel(requests, &session_id, &request_id)
                {
                    if cancel_registered_request(
                        &active,
                        cancellation,
                        privileged,
                        scheduler,
                        tasks,
                    )
                    .is_err()
                    {
                        return write_mcp_http_error(
                            &mut stream,
                            503,
                            mcp_unavailable("cancellation_unavailable"),
                            Some(session),
                        );
                    }
                    if let RequestCancellationTarget::Runtime(runtime_request_id) =
                        &active.cancellation
                    {
                        if spawn_runtime_cancellation_relay(
                            active.key.clone(),
                            runtime_request_id.clone(),
                            requests.clone(),
                            cancellation.clone(),
                        )
                        .is_err()
                        {
                            return write_mcp_http_error(
                                &mut stream,
                                503,
                                mcp_unavailable("cancellation_unavailable"),
                                Some(session),
                            );
                        }
                    }
                }
                return write_empty(&mut stream, 202, Some(session));
            }
        }
        return write_empty(&mut stream, 202, Some(session));
    }

    match method {
        "ping" => write_rpc_result(&mut stream, id, json!({}), Some(session)),
        "tools/list" => {
            let result = stable_tool_catalog();
            write_rpc_result(&mut stream, id, result, Some(session))
        }
        "tools/call" => {
            if !valid_downstream_request_id(&id) {
                return write_rpc_error(
                    &mut stream,
                    Value::Null,
                    -32600,
                    "Invalid Request",
                    Some(session),
                );
            }
            let Some(params) = object.get("params").and_then(Value::as_object) else {
                return write_rpc_error(
                    &mut stream,
                    id,
                    -32602,
                    "Invalid tools/call params",
                    Some(session),
                );
            };
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return write_rpc_error(
                    &mut stream,
                    id,
                    -32602,
                    "Invalid tools/call name",
                    Some(session),
                );
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.is_object() {
                return write_rpc_error(
                    &mut stream,
                    id,
                    -32602,
                    "Invalid tools/call arguments",
                    Some(session),
                );
            }
            if stopping.load(Ordering::Acquire) {
                return write_mcp_http_error(
                    &mut stream,
                    503,
                    mcp_unavailable("server_stopping"),
                    Some(session),
                );
            }
            let Some(effective) = policy_state.read() else {
                return write_mcp_http_error(
                    &mut stream,
                    503,
                    mcp_unavailable("control_plane_snapshot_unavailable"),
                    Some(session),
                );
            };
            let mode = effective.authority.effective;
            let scoped_request = request_key_from_json(session_id.clone(), &id)
                .expect("validated downstream request id");
            let _session_request_lease = SessionRequestLease::new(
                sessions.clone(),
                session_id.clone(),
                scoped_request.clone(),
            );
            let lane = scheduler_lane(name, &arguments);
            if lane == SchedulerLane::Work && !effective.work_authorized {
                requests.record_error(
                    scoped_request.clone(),
                    OperationError::new(
                        "RuntimeUnavailable",
                        ErrorCategory::Unavailable,
                        "control-plane intent has not converged",
                        true,
                    ),
                );
                return write_rpc_result(
                    &mut stream,
                    id,
                    FacadeError::new(
                        FacadeErrorCode::RuntimeUnavailable,
                        "控制面目标尚未与运行状态收敛",
                        true,
                    )
                    .to_mcp_result(),
                    Some(session),
                );
            }
            let (scheduled_task, _scheduler_permit) = match lane {
                SchedulerLane::Work => {
                    let task_id = tasks.queue(
                        session_id.clone(),
                        scoped_request.clone(),
                        public_task_kind(name, &arguments),
                        public_safe_summary(name, &arguments),
                    );
                    if requests
                        .register(
                            scoped_request.clone(),
                            RequestCancellationTarget::QueuedWork,
                        )
                        .is_err()
                    {
                        let _ = tasks.finish(&task_id, TerminalOutcome::Blocked);
                        return write_rpc_error(
                            &mut stream,
                            id,
                            -32600,
                            "Duplicate active request id in MCP session",
                            Some(session),
                        );
                    }
                    match scheduler.admit_work_for_request(
                        session_id.clone(),
                        task_id.clone(),
                        scoped_request.clone(),
                    ) {
                        Ok(permit) => {
                            let _ = tasks.mark_running(&task_id);
                            (Some(task_id), permit)
                        }
                        Err(
                            SchedulerAdmissionError::QueueCapacityExceeded
                            | SchedulerAdmissionError::ImmediateCapacityExceeded,
                        ) => {
                            let error = OperationError::new(
                                "QueueCapacityExceeded",
                                ErrorCategory::Capacity,
                                "work queue capacity was exceeded",
                                true,
                            )
                            .for_request(scoped_request.clone());
                            requests.record_error(scoped_request.clone(), error.clone());
                            requests.remove(&scoped_request);
                            let _ =
                                tasks.finish_with_error(&task_id, TerminalOutcome::Blocked, error);
                            return write_rpc_result(
                                &mut stream,
                                id,
                                FacadeError::new(
                                    FacadeErrorCode::QueueCapacityExceeded,
                                    "工作队列容量已满",
                                    true,
                                )
                                .to_mcp_result(),
                                Some(session),
                            );
                        }
                        Err(SchedulerAdmissionError::Cancelled) => {
                            requests.remove(&scoped_request);
                            let _ = tasks.finish(&task_id, TerminalOutcome::Cancelled);
                            return write_rpc_result(
                                &mut stream,
                                id,
                                FacadeError::new(
                                    FacadeErrorCode::ProcessCancelled,
                                    "排队任务已取消",
                                    false,
                                )
                                .to_mcp_result(),
                                Some(session),
                            );
                        }
                        Err(SchedulerAdmissionError::Closed) => {
                            requests.remove(&scoped_request);
                            let _ = tasks.finish(&task_id, TerminalOutcome::Cancelled);
                            return write_mcp_http_error(
                                &mut stream,
                                503,
                                mcp_unavailable("server_stopping"),
                                Some(session),
                            );
                        }
                    }
                }
                immediate => match scheduler.enter_immediate(immediate) {
                    Ok(permit) => (None, permit),
                    Err(SchedulerAdmissionError::ImmediateCapacityExceeded) => {
                        requests.record_error(
                            scoped_request.clone(),
                            OperationError::new(
                                "LaneCapacityExceeded",
                                ErrorCategory::Capacity,
                                "control-plane lane capacity was exceeded",
                                true,
                            ),
                        );
                        return write_rpc_result(
                            &mut stream,
                            id,
                            FacadeError::new(
                                FacadeErrorCode::QueueCapacityExceeded,
                                "控制面请求容量已满",
                                true,
                            )
                            .to_mcp_result(),
                            Some(session),
                        );
                    }
                    Err(SchedulerAdmissionError::Closed) => {
                        return write_mcp_http_error(
                            &mut stream,
                            503,
                            mcp_unavailable("server_stopping"),
                            Some(session),
                        );
                    }
                    Err(
                        SchedulerAdmissionError::QueueCapacityExceeded
                        | SchedulerAdmissionError::Cancelled,
                    ) => {
                        unreachable!("immediate lane does not queue")
                    }
                },
            };
            if name == "elevated_exec" {
                let task_id = scheduled_task
                    .clone()
                    .expect("elevated_exec is admitted through Work lane");
                let registered_task =
                    RegisteredTaskProjection::new(task_id, tasks.clone(), current_task.clone());
                let request_key = request_diagnostic_key(&id);
                record_mcp_request_start(&request_key, session, name);
                let result = handle_elevated_exec(
                    &mut stream,
                    id,
                    session,
                    mode,
                    arguments,
                    ElevatedCallContext {
                        guard,
                        privileged,
                        current_task: &registered_task,
                        requests,
                        stopping,
                    },
                );
                requests.remove(&scoped_request);
                return finalize_special_handler_request(&request_key, session, result);
            }
            if name == "filesystem" {
                let task_id = scheduled_task
                    .clone()
                    .expect("filesystem is admitted through Work lane");
                let registered_task =
                    RegisteredTaskProjection::new(task_id, tasks.clone(), current_task.clone());
                let result = match effective.authority.structured_paths {
                    StructuredPathAuthority::ActiveWorkspace => handle_workspace_filesystem(
                        &mut stream,
                        id,
                        session,
                        mode,
                        arguments,
                        WorkspaceFilesystemContext {
                            guard,
                            current_task: &registered_task,
                            requests,
                            stopping,
                        },
                    ),
                    StructuredPathAuthority::AdministratorBroker => {
                        handle_administrator_filesystem(
                            &mut stream,
                            id,
                            session,
                            mode,
                            &arguments,
                            AdministratorFilesystemContext {
                                guard,
                                workspace: observed_workspace,
                                privileged,
                                current_task: &registered_task,
                                requests,
                                stopping,
                            },
                        )
                    }
                };
                requests.remove(&scoped_request);
                return result;
            }
            if name == "task_control" {
                let request_key = request_diagnostic_key(&id);
                record_mcp_request_start(&request_key, session, name);
                let result = handle_task_control(
                    &mut stream,
                    id,
                    session,
                    mode,
                    arguments,
                    TaskControlContext {
                        guard,
                        public_policy,
                        cancellation,
                        current_task,
                        executions,
                        tasks,
                        scheduler,
                        observed_workspace,
                        requests,
                        privileged,
                    },
                );
                return finalize_special_handler_request(&request_key, session, result);
            }
            if name == "workspace_context" {
                let request_key = request_diagnostic_key(&id);
                record_mcp_request_start(&request_key, session, name);
                let decision = public_policy
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .decide_public(mode, name, &arguments);
                let mut result = if decision.allowed {
                    match render_workspace_context(
                        workspace_observation,
                        &public_policy
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                        mode,
                        effective.runtime.as_ref(),
                        &arguments,
                    ) {
                        Ok(result) => result,
                        Err(error) => error.to_mcp_result(),
                    }
                } else {
                    FacadeDenied {
                        reason: decision
                            .deny_reason
                            .expect("denied workspace_context decision contains reason"),
                        capability: decision.descriptor.capability,
                    }
                    .to_mcp_result()
                };
                if decision.allowed {
                    enrich_workspace_context_privilege(
                        &mut result,
                        &effective,
                        tasks,
                        executions,
                        scheduler,
                    );
                }
                return finalize_special_handler_request(
                    &request_key,
                    session,
                    write_rpc_result(&mut stream, id, result, Some(session)),
                );
            }
            let request_key = scoped_request.clone();
            let controlled_public_session = command_control_public_session(name, &arguments);
            let command_action = arguments.get("action").and_then(Value::as_str);
            if name == "command_control" && command_action == Some("adopt") {
                let decision = public_policy
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .decide_public(mode, name, &arguments);
                let result = if decision.allowed {
                    adopt_public_command_session(
                        controlled_public_session.as_ref(),
                        arguments.get("adoption_token").and_then(Value::as_str),
                        &session_id,
                        executions,
                    )
                } else {
                    FacadeDenied {
                        reason: decision
                            .deny_reason
                            .expect("denied command_control decision contains reason"),
                        capability: decision.descriptor.capability,
                    }
                    .to_mcp_result()
                };
                return write_rpc_result(&mut stream, id, result, Some(session));
            }
            // PublicSessionId is the stable, unguessable control capability for a detached
            // execution. MCP transport sessions are intentionally shorter lived and may be
            // recreated between exec -> poll/write/kill calls. Access remains resource scoped:
            // callers must present the exact PublicSessionId and no enumeration fallback exists.
            let private_request_id = next_private_request_id();
            let runtime_target = RequestCancellationTarget::Runtime(private_request_id.clone());
            let activated_request = if scheduled_task.is_some() {
                requests.replace_cancellation_target(&request_key, runtime_target)
            } else if requests
                .register(request_key.clone(), runtime_target)
                .is_ok()
            {
                requests.active(&request_key)
            } else {
                None
            };
            let Some(activated_request) = activated_request else {
                return write_rpc_error(
                    &mut stream,
                    id,
                    -32600,
                    "Duplicate active request id in MCP session",
                    Some(session),
                );
            };
            if activated_request.state == ActiveRequestState::CancellationRequested {
                let _ = cancel_registered_request(
                    &activated_request,
                    cancellation,
                    privileged,
                    scheduler,
                    tasks,
                );
                let _ = spawn_runtime_cancellation_relay(
                    request_key.clone(),
                    private_request_id.clone(),
                    requests.clone(),
                    cancellation.clone(),
                );
            }
            let registered_task = scheduled_task.clone();
            let mut guard = match lane {
                SchedulerLane::Work => guard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                SchedulerLane::Observation | SchedulerLane::Control => match guard.try_lock() {
                    Ok(guard) => guard,
                    Err(TryLockError::Poisoned(error)) => error.into_inner(),
                    Err(TryLockError::WouldBlock) => {
                        if name == "command_control" {
                            if let Some(public_session) = controlled_public_session.as_ref() {
                                record_mcp_request_start(
                                    &request_diagnostic_key(&id),
                                    session,
                                    name,
                                );
                                let decision = public_policy
                                    .read()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .decide_public(mode, name, &arguments);
                                let result = if decision.allowed {
                                    direct_command_control_during_work(
                                        &arguments,
                                        public_session,
                                        &session_id,
                                        executions,
                                        cancellation,
                                        observed_workspace,
                                        private_request_id.clone(),
                                    )
                                } else {
                                    FacadeDenied {
                                        reason: decision.deny_reason.expect(
                                            "denied command_control decision contains reason",
                                        ),
                                        capability: decision.descriptor.capability,
                                    }
                                    .to_mcp_result()
                                };
                                if let Some(error) =
                                    operation_error_from_facade_result(&Ok(result.clone()))
                                {
                                    requests.record_error(request_key.clone(), error);
                                }
                                requests.remove(&request_key);
                                return write_rpc_result(&mut stream, id, result, Some(session));
                            }
                        }
                        requests.record_error(
                            request_key.clone(),
                            OperationError::new(
                                "RuntimeUnavailable",
                                ErrorCategory::Unavailable,
                                "control lane is temporarily unavailable",
                                true,
                            ),
                        );
                        requests.remove(&request_key);
                        return write_rpc_result(
                            &mut stream,
                            id,
                            FacadeError::new(
                                FacadeErrorCode::RuntimeUnavailable,
                                "控制面正在处理工作请求",
                                true,
                            )
                            .to_mcp_result(),
                            Some(session),
                        );
                    }
                },
            };
            if stopping.load(Ordering::Acquire) {
                requests.remove(&request_key);
                if let Some(task_id) = &registered_task {
                    let _ = tasks.finish(task_id, TerminalOutcome::Lost);
                }
                return write_mcp_http_error(
                    &mut stream,
                    503,
                    mcp_unavailable("server_stopping"),
                    Some(session),
                );
            }
            record_mcp_request_start(&request_diagnostic_key(&id), session, name);
            let private_request_value = rpc_request_id_to_json(&private_request_id);
            let call_task_id = registered_task
                .clone()
                .unwrap_or_else(|| TaskId::new(format!("projection-{}", private_request_id)));
            let mut result = guard.call_tool_for_task(
                mode,
                name,
                arguments,
                TaskCallIdentity {
                    request_id: Some(&private_request_value),
                    task_id: call_task_id,
                    owner_session: Some(session_id.clone()),
                },
                |status| {
                    if let (
                        Some(task_id),
                        CurrentTaskStatus::Active(CurrentTask {
                            state: TaskExecutionState::Running,
                            ..
                        }),
                    ) = (&registered_task, &status)
                    {
                        let _ = tasks.mark_running(task_id);
                    }
                    let _ = status;
                    current_task.wake();
                },
            );
            if requests.cancellation_was_requested(&request_key) {
                result = normalize_accepted_request_cancellation(name, result);
            }
            if let Some(error) = operation_error_from_facade_result(&result) {
                requests.record_error(request_key.clone(), error.clone());
                if let Some(task_id) = &registered_task {
                    let _ = tasks.finish_with_error(task_id, task_terminal_outcome(&result), error);
                }
            }
            requests.remove(&request_key);
            if let Some(task_id) = &registered_task {
                let _ = tasks.finish(task_id, task_terminal_outcome(&result));
                current_task.wake();
            }
            match result {
                Ok(mut result) => {
                    if name == "workspace_context" {
                        enrich_workspace_context_privilege(
                            &mut result,
                            &effective,
                            tasks,
                            executions,
                            scheduler,
                        );
                    }
                    write_rpc_result(&mut stream, id, result, Some(session))
                }
                Err(FacadeCallError::Denied(denied)) => {
                    write_rpc_result(&mut stream, id, denied.to_mcp_result(), Some(session))
                }
            }
        }
        _ => write_rpc_error(&mut stream, id, -32601, "Method not found", Some(session)),
    }
}
