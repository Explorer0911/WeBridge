use crate::mcp::resource_access::owned_task_detail;

use super::*;

pub(crate) fn handle_task_control(
    stream: &mut TcpStream,
    id: Value,
    session: &str,
    mode: PermissionMode,
    arguments: Value,
    context: TaskControlContext<'_>,
) -> Result<(), ()> {
    let TaskControlContext {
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
    } = context;
    {
        let policy = public_policy
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let decision = policy.decide_public(mode, "task_control", &arguments);
        if !decision.allowed {
            let denied = FacadeDenied {
                reason: decision
                    .deny_reason
                    .expect("denied task_control decision contains reason"),
                capability: decision.descriptor.capability,
            };
            return write_rpc_result(stream, id, denied.to_mcp_result(), Some(session));
        }
    }

    let Some(action) = arguments.get("action").and_then(Value::as_str) else {
        return write_rpc_error(
            stream,
            id,
            -32602,
            "Invalid task_control action",
            Some(session),
        );
    };
    let before = current_task.latest_snapshot();
    let session_id = McpSessionId::new(session);
    let data = match action {
        "list" => task_control_list(tasks, executions, &session_id),
        "get" => match guard.try_lock() {
            _ if arguments.get("task_id").is_some() => {
                match task_control_get_by_id(
                    &arguments,
                    tasks,
                    executions,
                    &session_id,
                    observed_workspace,
                ) {
                    Ok(data) => data,
                    Err(error) => {
                        return write_rpc_result(stream, id, error.to_mcp_result(), Some(session));
                    }
                }
            }
            Ok(guard) => guard.task_aggregate_snapshot(),
            Err(TryLockError::WouldBlock) => {
                task_control_snapshot_with_terminal(&before, executions)
            }
            Err(TryLockError::Poisoned(error)) => error.into_inner().task_aggregate_snapshot(),
        },
        "cancel" => {
            let control_request = request_key_from_json(session_id.clone(), &id)
                .expect("validated task_control request id");
            let requested = match cancel_task_id_argument(&arguments) {
                Ok(requested) => requested,
                Err(error) => {
                    return write_rpc_result(stream, id, error.to_mcp_result(), Some(session));
                }
            };
            let checkpoint_store = WorkflowCheckpointStore::for_workspace(observed_workspace).ok();
            let explicit_task_capability = requested.is_some();
            let mut candidates = requested
                .as_ref()
                .filter(|task_id| {
                    task_is_cancellable_owned(tasks, executions, task_id, &session_id)
                })
                .cloned()
                .into_iter()
                .collect::<BTreeSet<_>>();
            if !explicit_task_capability {
                candidates = cancellable_task_ids(tasks, executions, &session_id);
            }
            if let Some(workflow_id) = checkpoint_store
                .as_ref()
                .and_then(|store| store.active_owned_workflow::<Value>(session).ok().flatten())
            {
                let workflow_task = TaskId::new(workflow_id);
                if !candidates.contains(&workflow_task) {
                    candidates.insert(workflow_task);
                }
            }
            if let Some(requested_task) = requested.as_ref() {
                if checkpoint_store.as_ref().is_some_and(|store| {
                    store
                        .active_owned_workflow::<Value>(session)
                        .ok()
                        .flatten()
                        .as_deref()
                        == Some(requested_task.as_str())
                }) {
                    candidates.insert(requested_task.clone());
                }
            }
            if !explicit_task_capability && candidates.is_empty() {
                if let Some(workflow_id) = checkpoint_store
                    .as_ref()
                    .and_then(|store| store.active_workflow::<Value>().ok().flatten())
                {
                    let _ = workflow_id;
                    let error = FacadeError::new(
                        FacadeErrorCode::TaskNotOwned,
                        "an active durable workflow is owned by another MCP session",
                        false,
                    );
                    return write_rpc_result(stream, id, error.to_mcp_result(), Some(session));
                }
                if let Some(execution) = executions.latest_running() {
                    let _ = execution;
                    let error = FacadeError::new(
                        FacadeErrorCode::TaskNotOwned,
                        "an active detached execution is owned by another MCP session",
                        false,
                    );
                    return write_rpc_result(stream, id, error.to_mcp_result(), Some(session));
                }
            }
            let selected = match select_cancellable_task(requested, candidates) {
                Ok(selected) => selected,
                Err(error) => {
                    return write_rpc_result(stream, id, error.to_mcp_result(), Some(session));
                }
            };
            let mut cancelled = 0u64;
            let mut queued_cancelled = false;
            let mut workflow_cancelled = false;
            if let Some(task_id) = &selected {
                workflow_cancelled = checkpoint_store.as_ref().is_some_and(|store| {
                    store
                        .cancel_owned::<Value>(task_id.as_str(), session)
                        .unwrap_or(false)
                });
                queued_cancelled = scheduler.cancel_queued_task(&session_id, task_id);
                if queued_cancelled {
                    let _ = tasks.finish(task_id, TerminalOutcome::Cancelled);
                }
                let active_request = tasks.get(task_id).map(|task| task.request);
                let running_executions = executions
                    .running_owned_by(&session_id)
                    .into_iter()
                    .filter(|execution| &execution.task_id == task_id)
                    .collect::<Vec<_>>();
                for execution in running_executions {
                    let cancellation_requested =
                        execution.runtime_handle.as_ref().is_some_and(|handle| {
                            if executions
                                .request_cancellation(&execution.public_session_id, "KILL")
                                .is_err()
                            {
                                return false;
                            }
                            match cancellation.kill_command_session(handle.as_str(), 0) {
                                Ok(result)
                                    if result.get("isError").and_then(Value::as_bool)
                                        == Some(true) =>
                                {
                                    true
                                }
                                Ok(result) => {
                                    if let Some(terminal) = runtime_cancellation_terminal(result) {
                                        let _ = executions.finish(&execution.id, terminal);
                                    }
                                    true
                                }
                                Err(CodingToolsRuntimeError::RequestTimeout) => true,
                                Err(_) => true,
                            }
                        });
                    if cancellation_requested {
                        let reached_terminal = executions
                            .execution_for_public_session(&execution.public_session_id)
                            .is_some_and(|execution| execution.state.is_terminal());
                        if reached_terminal
                            && WorkflowCheckpointStore::for_workspace(observed_workspace)
                                .and_then(|store| {
                                    store.settle_command_kill::<Value>(
                                        execution.public_session_id.as_str(),
                                    )
                                })
                                .is_err()
                        {
                            requests.record_error(
                                control_request.clone(),
                                OperationError::new(
                                    "WorkflowCheckpointUnavailable",
                                    ErrorCategory::Unavailable,
                                    "workflow checkpoint could not settle after cancellation",
                                    true,
                                ),
                            );
                        }
                        cancelled = cancelled.saturating_add(1);
                    }
                }
                if let Some(request_key) = active_request {
                    if let Some(active) = requests.request_cancellation(&request_key) {
                        if cancel_registered_request(
                            &active,
                            cancellation,
                            privileged,
                            scheduler,
                            tasks,
                        )
                        .is_ok()
                        {
                            cancelled = cancelled.saturating_add(1);
                        }
                    }
                }
            }
            if queued_cancelled || cancelled > 0 {
                if let Some(task_id) = &selected {
                    wait_for_task_cancel_settlement(
                        tasks,
                        executions,
                        task_id,
                        Duration::from_millis(500),
                    );
                }
            }
            let cancellation_requested = workflow_cancelled || queued_cancelled || cancelled > 0;
            if !cancellation_requested {
                let error = FacadeError::new(
                    FacadeErrorCode::RuntimeUnavailable,
                    "The task exists, but no owned cancellation target accepted the request",
                    true,
                )
                .with_details(json!({
                    "task_id": selected.as_ref().map(TaskId::as_str),
                }));
                return write_rpc_result(stream, id, error.to_mcp_result(), Some(session));
            }
            let durable_cancelled = workflow_cancelled
                || selected.as_ref().is_some_and(|task_id| {
                    tasks.get(task_id).is_some_and(|task| {
                        task.lifecycle == LifecycleState::Terminal(TerminalOutcome::Cancelled)
                    })
                });
            let mut data = match guard.try_lock() {
                Ok(guard) => guard.task_aggregate_snapshot(),
                Err(TryLockError::WouldBlock) => {
                    task_control_snapshot_with_terminal(&current_task.latest_snapshot(), executions)
                }
                Err(TryLockError::Poisoned(error)) => error.into_inner().task_aggregate_snapshot(),
            };
            if let Some(object) = data.as_object_mut() {
                object.insert("cancelled_requests".into(), Value::from(cancelled));
                object.insert(
                    "cancellation_requested".into(),
                    Value::Bool(cancellation_requested),
                );
                object.insert(
                    "cancelled_queued_tasks".into(),
                    Value::from(u64::from(queued_cancelled)),
                );
                object.insert(
                    "durable_task_cancelled".into(),
                    Value::Bool(durable_cancelled),
                );
                object.insert("workflow_cancelled".into(), Value::Bool(workflow_cancelled));
            }
            data
        }
        _ => {
            return write_rpc_error(
                stream,
                id,
                -32602,
                "Invalid task_control action",
                Some(session),
            );
        }
    };
    let mut data = data;
    if let Some(object) = data.as_object_mut() {
        object
            .entry("availability")
            .or_insert_with(|| Value::String("ready".into()));
    }
    let data = merge_control_plane_activity(data, tasks, executions, scheduler);
    write_rpc_result(
        stream,
        id,
        stable_success(data, "Task control completed"),
        Some(session),
    )
}

pub(crate) fn task_control_list(
    tasks: &TaskRegistry,
    executions: &ExecutionRegistry,
    owner: &McpSessionId,
) -> Value {
    let owned_tasks = tasks.owned_by(owner);
    let visible_executions = executions
        .all()
        .into_iter()
        .filter(|execution| execution.owner_session.as_ref() == Some(owner))
        .collect::<Vec<_>>();
    json!({
        "state": if owned_tasks.iter().any(|task| !task.lifecycle.is_terminal()) || visible_executions.iter().any(|execution| !execution.state.is_terminal()) { "active" } else { "idle" },
        "tasks": owned_tasks,
        "executions": visible_executions,
    })
}

pub(crate) fn task_control_get_by_id(
    arguments: &Value,
    tasks: &TaskRegistry,
    executions: &ExecutionRegistry,
    owner: &McpSessionId,
    workspace: &Path,
) -> Result<Value, FacadeError> {
    let task_id = arguments
        .get("task_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(TaskId::new)
        .ok_or_else(|| FacadeError::new(FacadeErrorCode::InvalidArgument, "task_id 无效", false))?;
    owned_task_detail(&task_id, owner, workspace, tasks, executions)
}

pub(crate) fn wait_for_task_cancel_settlement(
    tasks: &TaskRegistry,
    executions: &ExecutionRegistry,
    task_id: &TaskId,
    max_wait: Duration,
) {
    let deadline = Instant::now() + max_wait;
    while task_is_cancellable(tasks, executions, task_id) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn cancel_task_id_argument(arguments: &Value) -> Result<Option<TaskId>, FacadeError> {
    match arguments.get("task_id") {
        None => Ok(None),
        Some(Value::String(value)) if !value.trim().is_empty() => {
            Ok(Some(TaskId::new(value.clone())))
        }
        Some(_) => Err(FacadeError::new(
            FacadeErrorCode::InvalidArgument,
            "task_id 必须是非空字符串",
            false,
        )),
    }
}

pub(crate) fn cancellable_task_ids(
    tasks: &TaskRegistry,
    executions: &ExecutionRegistry,
    owner: &McpSessionId,
) -> BTreeSet<TaskId> {
    tasks
        .active_owned_by(owner)
        .into_iter()
        .map(|task| task.id)
        .chain(
            executions
                .running_owned_by(owner)
                .into_iter()
                .map(|execution| execution.task_id),
        )
        .collect()
}

pub(crate) fn select_cancellable_task(
    requested: Option<TaskId>,
    candidates: BTreeSet<TaskId>,
) -> Result<Option<TaskId>, FacadeError> {
    if let Some(task_id) = requested {
        return if candidates.contains(&task_id) {
            Ok(Some(task_id))
        } else {
            Err(FacadeError::new(
                FacadeErrorCode::TaskNotOwned,
                "任务不属于当前 MCP Session 或已终止",
                false,
            ))
        };
    }
    match candidates.len() {
        0 => Err(FacadeError::new(
            FacadeErrorCode::NotFound,
            "当前作用域内没有可取消任务",
            false,
        )),
        1 => Ok(candidates.into_iter().next()),
        _ => Err(FacadeError::new(
            FacadeErrorCode::TaskIdRequired,
            "当前 MCP Session 有多个可取消任务，请指定 task_id",
            false,
        )),
    }
}

pub(crate) fn task_is_cancellable(
    tasks: &TaskRegistry,
    executions: &ExecutionRegistry,
    task_id: &TaskId,
) -> bool {
    tasks
        .get(task_id)
        .is_some_and(|task| !task.lifecycle.is_terminal())
        || executions
            .running()
            .iter()
            .any(|execution| &execution.task_id == task_id)
}

pub(crate) fn task_is_cancellable_owned(
    tasks: &TaskRegistry,
    executions: &ExecutionRegistry,
    task_id: &TaskId,
    owner: &McpSessionId,
) -> bool {
    tasks
        .get(task_id)
        .is_some_and(|task| &task.owner_session == owner && !task.lifecycle.is_terminal())
        || executions
            .running_owned_by(owner)
            .iter()
            .any(|execution| &execution.task_id == task_id)
}

pub(crate) fn runtime_cancellation_terminal(result: Value) -> Option<ExecutionTerminal> {
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let structured = result.get("structuredContent")?;
    let status = structured.get("status").and_then(Value::as_str)?;
    if !matches!(status, "killed" | "terminated" | "cancelled") {
        return None;
    }
    Some(ExecutionTerminal {
        outcome: TerminalOutcome::Cancelled,
        exit_code: structured.get("exit_code").and_then(Value::as_i64),
        signal: structured
            .get("signal")
            .and_then(Value::as_str)
            .map(str::to_string),
        output_refs: Vec::new(),
        error_code: Some("ProcessCancelled".to_string()),
        completed_at_ms: unix_time_ms(),
    })
}

pub(crate) fn direct_command_control_during_work(
    arguments: &Value,
    public_session_id: &PublicSessionId,
    owner_session: &McpSessionId,
    executions: &ExecutionRegistry,
    cancellation: &McpCancellationClient,
    workspace: &Path,
    private_request_id: RpcRequestId,
) -> Value {
    if executions
        .execution_for_public_session(public_session_id)
        .is_none_or(|execution| execution.owner_session.as_ref() != Some(owner_session))
    {
        return FacadeError::new(
            FacadeErrorCode::TaskNotOwned,
            "command session is not owned by the current MCP session",
            false,
        )
        .to_mcp_result();
    }
    let action = match arguments.get("action").and_then(Value::as_str) {
        Some("poll") => CommandControlAction::Poll,
        Some("write") => CommandControlAction::Write,
        Some("kill") => CommandControlAction::Kill,
        _ => {
            return FacadeError::new(
                FacadeErrorCode::InvalidArgument,
                "command_control action 无效",
                false,
            )
            .to_mcp_result();
        }
    };
    let Some(object) = arguments.as_object() else {
        return FacadeError::new(FacadeErrorCode::InvalidArgument, "命令控制参数无效", false)
            .to_mcp_result();
    };
    let allowed = match action {
        CommandControlAction::Poll => &["action", "session_id", "wait_ms"][..],
        CommandControlAction::Write => &["action", "session_id", "chars", "wait_ms"][..],
        CommandControlAction::Kill => &["action", "session_id", "signal", "wait_ms"][..],
    };
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return FacadeError::new(FacadeErrorCode::InvalidArgument, "命令控制参数无效", false)
            .to_mcp_result();
    }
    let signal = if action == CommandControlAction::Kill {
        match object.get("signal").and_then(Value::as_str) {
            None | Some("TERM") => Some(CommandKillSignal::Term),
            Some("KILL") => Some(CommandKillSignal::Kill),
            Some("INT") => Some(CommandKillSignal::Interrupt),
            Some(_) => {
                return FacadeError::new(
                    FacadeErrorCode::InvalidArgument,
                    "命令终止信号无效",
                    false,
                )
                .to_mcp_result();
            }
        }
    } else {
        None
    };
    let wait_ms = arguments
        .get("wait_ms")
        .and_then(Value::as_u64)
        .unwrap_or(if action == CommandControlAction::Kill {
            5_000
        } else {
            0
        })
        .min(30_000);
    let result = match control_command_during_work(
        CommandControlRequest {
            action,
            chars: arguments
                .get("chars")
                .and_then(Value::as_str)
                .map(str::to_string),
            signal,
            wait_ms,
            request_id: private_request_id,
            public_session_id: public_session_id.clone(),
        },
        executions,
        cancellation,
    ) {
        Ok(result) => result,
        Err(error) => {
            let (code, message, retryable) = match error {
                CommandControlError::InvalidRequest => {
                    (FacadeErrorCode::InvalidArgument, "命令控制参数无效", false)
                }
                CommandControlError::SessionUnavailable => {
                    (FacadeErrorCode::SessionUnavailable, "命令会话不可用", false)
                }
                CommandControlError::RuntimeUnavailable => (
                    FacadeErrorCode::RuntimeUnavailable,
                    "命令控制通道不可用",
                    true,
                ),
                CommandControlError::RuntimeCapabilityMismatch => (
                    FacadeErrorCode::RuntimeCapabilityMismatch,
                    "命令控制响应无效",
                    false,
                ),
                CommandControlError::OperationTimedOut => (
                    FacadeErrorCode::OperationTimedOut,
                    "命令控制请求已达到 wait_ms 时间预算",
                    true,
                ),
                CommandControlError::ExecutionConflict => (
                    FacadeErrorCode::SessionUnavailable,
                    "命令终态发生冲突",
                    false,
                ),
            };
            return FacadeError::new(code, message, retryable).to_mcp_result();
        }
    };
    let checkpoint_settled = action != CommandControlAction::Kill
        || result.status == RuntimeCommandStatus::Running
        || WorkflowCheckpointStore::for_workspace(workspace)
            .and_then(|store| store.settle_command_kill::<Value>(result.public_session_id.as_str()))
            .is_ok();
    direct_command_result_to_mcp(result, action, checkpoint_settled)
}

pub(crate) fn direct_command_result_to_mcp(
    result: CommandControlResult,
    _action: CommandControlAction,
    checkpoint_settled: bool,
) -> Value {
    let stderr = public_command_stderr(&result.stderr);
    let output = [result.stdout.as_str(), stderr.as_str()]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(if result.stdout.is_empty() || stderr.is_empty() {
            ""
        } else {
            "\n"
        });
    let mut data = Map::new();
    data.insert(
        "status".into(),
        Value::String(result.status.as_str().into()),
    );
    data.insert(
        "session_id".into(),
        Value::String(result.public_session_id.as_str().to_string()),
    );
    data.insert("task_id".into(), Value::String(result.task_id.to_string()));
    data.insert("output".into(), Value::String(output));
    data.insert("elapsed_ms".into(), Value::from(result.elapsed_ms));
    if let Some(exit_code) = result.exit_code {
        data.insert("exit_code".into(), Value::from(exit_code));
    }
    if let Some(signal) = result.signal {
        data.insert("signal".into(), Value::String(signal));
    }
    if let Some(truncated) = result.truncated {
        data.insert("truncated".into(), Value::Bool(truncated));
    }
    if !checkpoint_settled {
        return stable_command_error(
            FacadeErrorCode::RuntimeUnavailable,
            "命令已终止，但工作流恢复状态不可用",
            data,
        );
    }

    match result.status {
        RuntimeCommandStatus::Running => stable_success(Value::Object(data), "Command running"),
        RuntimeCommandStatus::Completed => stable_success(Value::Object(data), "Command completed"),
        RuntimeCommandStatus::Cancelled => stable_success(Value::Object(data), "Command cancelled"),
        RuntimeCommandStatus::TimedOut => {
            stable_command_error(FacadeErrorCode::ProcessTimedOut, "Command timed out", data)
        }
        RuntimeCommandStatus::Failed => {
            stable_command_error(FacadeErrorCode::ProcessFailed, "Command failed", data)
        }
        RuntimeCommandStatus::Lost => {
            stable_command_error(FacadeErrorCode::SessionUnavailable, "Command lost", data)
        }
    }
}
