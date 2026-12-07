use super::*;

mod request_lifecycle;
mod task_activity;
mod admin_filesystem;
mod elevated_routes;
mod task_control;

pub(crate) use admin_filesystem::{
    administrator_absolute_path, administrator_filesystem_error_result,
    administrator_filesystem_result_data, administrator_filesystem_spec,
    handle_administrator_filesystem, validate_workspace_side_path,
};
pub(crate) use elevated_routes::{
    ElevatedExecRoute, append_elevated_exec_tool, elevated_exec_error_output_schema,
    elevated_exec_output_schema, elevated_exec_spec, finish_elevated_task, handle_elevated_exec,
    inline_output, project_elevated_task,
};
pub(crate) use task_control::{
    cancel_task_id_argument, cancellable_task_ids, direct_command_control_during_work,
    direct_command_result_to_mcp, handle_task_control, runtime_cancellation_terminal,
    select_cancellable_task, task_control_get_by_id, task_control_list, task_is_cancellable,
    task_is_cancellable_owned, wait_for_task_cancel_settlement,
};

pub(crate) use request_lifecycle::{
    activate_request_target, cancel_registered_request, command_control_public_session, is_work_tool,
    next_private_request_id, normalize_accepted_request_cancellation, operation_error_from_facade_result,
    registered_request_for_transport_cancel, request_id, request_key_from_json, rpc_request_id_from_json,
    rpc_request_id_to_json, scheduler_lane, spawn_runtime_cancellation_relay, task_terminal_outcome,
    valid_downstream_request_id,
};
pub(crate) use task_activity::{
    latest_registry_activity, merge_control_plane_activity, registered_task_activity_value,
    running_execution_activity_value, task_control_snapshot, task_control_snapshot_with_terminal,
    unix_time_ms, workflow_activity_value,
};

pub(crate) fn adopt_public_command_session(
    public_session_id: Option<&PublicSessionId>,
    adoption_token: Option<&str>,
    owner: &McpSessionId,
    executions: &ExecutionRegistry,
) -> Value {
    let Some(public_session_id) = public_session_id else {
        return FacadeError::new(
            FacadeErrorCode::InvalidArgument,
            "adopt 需要 session_id",
            false,
        )
        .to_mcp_result();
    };
    let Some(adoption_token) = adoption_token.filter(|value| !value.is_empty()) else {
        return FacadeError::new(
            FacadeErrorCode::InvalidArgument,
            "adopt requires adoption_token",
            false,
        )
        .with_details(json!({"field":"adoption_token"}))
        .to_mcp_result();
    };
    let adoption_token = crate::domain::AdoptionToken::new(adoption_token);
    match executions.adopt_owner(public_session_id, &adoption_token, owner.clone()) {
        Ok(adopted) => stable_success(
            json!({
                "status":"running",
                "session_id":adopted.execution.public_session_id,
                "task_id":adopted.execution.task_id,
                "execution_id":adopted.execution.id,
                "adoption_token":adopted.next_adoption_token.expose(),
                "adopted":true,
            }),
            "Command session adopted",
        ),
        Err(ExecutionRegistryError::AlreadyTerminal { .. }) => FacadeError::new(
            FacadeErrorCode::SessionUnavailable,
            "命令已经终止，不能接管",
            false,
        )
        .to_mcp_result(),
        Err(ExecutionRegistryError::UnknownPublicSession(_)) => FacadeError::new(
            FacadeErrorCode::SessionUnavailable,
            "命令会话不存在或已回收",
            false,
        )
        .to_mcp_result(),
        Err(
            ExecutionRegistryError::OwnerConflict { .. } | ExecutionRegistryError::NotOrphaned(_),
        ) => FacadeError::new(
            FacadeErrorCode::TaskNotOwned,
            "command session still has an active MCP owner",
            false,
        )
        .to_mcp_result(),
        Err(ExecutionRegistryError::AdoptionDenied) => FacadeError::new(
            FacadeErrorCode::SessionUnavailable,
            "command session or adoption credential is unavailable",
            false,
        )
        .to_mcp_result(),
        Err(_) => FacadeError::new(
            FacadeErrorCode::RuntimeUnavailable,
            "命令会话接管失败",
            true,
        )
        .to_mcp_result(),
    }
}

pub(crate) fn enrich_workspace_context_privilege(
    result: &mut Value,
    control: &PolicyControlState,
    tasks: &TaskRegistry,
    executions: &ExecutionRegistry,
    scheduler: &Scheduler,
) {
    let authority = &control.authority;
    let state = &authority.broker;
    let (observed_privilege_state, broker_state, uac_state) = match state {
        PrivilegeState::Disabled => ("disabled", "offline", "not_requested"),
        PrivilegeState::Requested => ("requested", "offline", "not_requested"),
        PrivilegeState::AwaitingUac => ("awaiting_uac", "starting", "awaiting_user"),
        PrivilegeState::Active { .. } => ("active", "active", "authorized"),
        PrivilegeState::Faulted(_) => ("faulted", "faulted", "faulted"),
    };
    let desired_permission = match authority.desired {
        PermissionMode::Edit => "edit",
        PermissionMode::Full => "full",
        PermissionMode::Elevated => "elevated",
    };
    let privilege_state = if authority.desired == PermissionMode::Elevated {
        observed_privilege_state
    } else {
        "disabled"
    };
    let effective_permission = match authority.effective {
        PermissionMode::Edit => "edit",
        PermissionMode::Full => "full",
        PermissionMode::Elevated => "elevated",
    };
    let authority_reconciliation = match authority.reconciliation {
        crate::control_plane::convergence::AuthorityReconciliation::Converged => "converged",
        crate::control_plane::convergence::AuthorityReconciliation::AuthorizationRequired => {
            "authorization_required"
        }
        crate::control_plane::convergence::AuthorityReconciliation::AwaitingAuthorization => {
            "awaiting_authorization"
        }
        crate::control_plane::convergence::AuthorityReconciliation::BrokerUnavailable => {
            "broker_unavailable"
        }
        crate::control_plane::convergence::AuthorityReconciliation::DisablePending => {
            "disable_pending"
        }
    };
    let administrator_token_available = matches!(
        authority.structured_paths,
        StructuredPathAuthority::AdministratorBroker
    );
    let elevated_route_available = administrator_token_available;
    let Some(data) = result
        .pointer_mut("/structuredContent/data")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    data.insert(
        "elevated_route_available".into(),
        Value::Bool(elevated_route_available),
    );
    data.insert(
        "permission_mode".into(),
        Value::String(effective_permission.into()),
    );
    data.insert(
        "workspace_scope".into(),
        Value::String(
            match authority.structured_paths {
                StructuredPathAuthority::ActiveWorkspace => "structured_tools_active_workspace",
                StructuredPathAuthority::AdministratorBroker => "administrator_broker_paths",
            }
            .into(),
        ),
    );
    data.insert(
        "ordinary_route_token".into(),
        Value::String("current_windows_user".into()),
    );
    data.insert(
        "privilege_state".into(),
        Value::String(privilege_state.into()),
    );
    data.insert("broker_state".into(), Value::String(broker_state.into()));
    data.insert("uac_state".into(), Value::String(uac_state.into()));
    data.insert(
        "authority".into(),
        json!({
            "desired_permission":desired_permission,
            "observed_privilege":observed_privilege_state,
            "observed_broker":broker_state,
            "observed_uac":uac_state,
            "effective_permission":effective_permission,
            "reconciliation":authority_reconciliation,
            "revision":control.revision,
        }),
    );
    let aggregate = data
        .get("current_task")
        .cloned()
        .unwrap_or_else(|| json!({"state":"idle"}));
    data.insert(
        "current_task".into(),
        merge_control_plane_activity(aggregate, tasks, executions, scheduler),
    );
    data.insert(
        "administrator_token_available".into(),
        Value::Bool(administrator_token_available),
    );
    data.insert("selected_route".into(), Value::String("ordinary".into()));
    if let Some(capabilities) = data.get_mut("capabilities").and_then(Value::as_object_mut) {
        let reason = if elevated_route_available {
            Value::Null
        } else if authority.desired != PermissionMode::Elevated {
            Value::String("permission_mode_not_elevated".into())
        } else {
            Value::String("broker_not_active".into())
        };
        capabilities.insert(
            "elevated_route".into(),
            json!({"available":elevated_route_available,"reason":reason}),
        );
    }
}


pub(crate) fn stable_tool_catalog() -> Value {
    let mut result = stable_public_tool_catalog();
    append_elevated_exec_tool(&mut result);
    result
}

pub(crate) fn stable_tool_catalog_signature() -> String {
    serde_json::to_string(&json!({
        "api_revision": AGENT_API_REVISION,
        "catalog": stable_tool_catalog()
    }))
    .expect("WeBridge public tool catalog signature is serializable")
}

pub(crate) fn elevation_required_result() -> Value {
    FacadeError::new(
        FacadeErrorCode::ElevationRequired,
        "需要有效的管理员 Broker 授权",
        true,
    )
    .to_mcp_result()
}

pub(crate) fn privileged_filesystem_unavailable_result() -> Value {
    FacadeError::new(
        FacadeErrorCode::PrivilegedRouteNotAvailable,
        "管理员 Broker 文件系统操作不可用",
        true,
    )
    .to_mcp_result()
}

pub(crate) fn filesystem_task_kind(action: FilesystemAction) -> TaskKind {
    match action {
        FilesystemAction::List
        | FilesystemAction::Stat
        | FilesystemAction::Read
        | FilesystemAction::Hash => TaskKind::ReadFile,
        FilesystemAction::Search | FilesystemAction::SearchContent => TaskKind::SearchCode,
        FilesystemAction::Write
        | FilesystemAction::Replace
        | FilesystemAction::Patch
        | FilesystemAction::Copy
        | FilesystemAction::Move
        | FilesystemAction::Delete => TaskKind::ModifyFile,
    }
}

pub(crate) fn project_filesystem_task(
    current_task: &RegisteredTaskProjection,
    kind: TaskKind,
    state: TaskExecutionState,
) {
    current_task.project(
        CurrentTaskStatus::project(kind, SafeTaskSummary::Omitted, state)
            .expect("filesystem task state is valid"),
    );
}

pub(crate) fn finish_filesystem_task(
    current_task: &RegisteredTaskProjection,
    kind: TaskKind,
    terminal: Option<TaskExecutionState>,
) {
    if let Some(state) = terminal {
        project_filesystem_task(current_task, kind, state);
    }
    current_task.project(CurrentTaskStatus::Idle);
}

pub(crate) fn handle_workspace_filesystem(
    stream: &mut TcpStream,
    id: Value,
    session: &str,
    mode: PermissionMode,
    arguments: Value,
    context: WorkspaceFilesystemContext<'_>,
) -> Result<(), ()> {
    let WorkspaceFilesystemContext {
        guard,
        current_task,
        requests,
        stopping,
    } = context;
    let request_key = request_diagnostic_key(&id);
    record_mcp_request_start(&request_key, session, "filesystem");
    let request = match parse_filesystem_request(&arguments) {
        Ok(request) => request,
        Err(error) => {
            project_filesystem_task(
                current_task,
                TaskKind::ReadFile,
                TaskExecutionState::Blocked,
            );
            current_task.project(CurrentTaskStatus::Idle);
            return finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(stream, id, error.to_mcp_result(), Some(session)),
            );
        }
    };
    let kind = filesystem_task_kind(request.action);
    let workspace_authority = {
        let execution_guard = guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if stopping.load(Ordering::Acquire) {
            return write_mcp_http_error(
                stream,
                503,
                mcp_unavailable("server_stopping"),
                Some(session),
            );
        }
        if let Err(FacadeCallError::Denied(denied)) =
            execution_guard.authorize_public_request(mode, "filesystem", &arguments)
        {
            project_filesystem_task(current_task, kind, TaskExecutionState::Blocked);
            current_task.project(CurrentTaskStatus::Idle);
            return finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(stream, id, denied.to_mcp_result(), Some(session)),
            );
        }
        if let Err(error) = execution_guard.validate_workspace_identity() {
            project_filesystem_task(current_task, kind, TaskExecutionState::Blocked);
            current_task.project(CurrentTaskStatus::Idle);
            return finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(stream, id, error.to_mcp_result(), Some(session)),
            );
        }
        execution_guard.workspace_authority()
    };

    let cancellation = FilesystemCancellation::default();
    let registry_key = request_key_from_json(McpSessionId::new(session), &id)
        .expect("validated downstream request id");
    let Ok(active_request) = activate_request_target(
        requests,
        &registry_key,
        RequestCancellationTarget::WorkspaceFilesystem(cancellation.clone()),
    ) else {
        return write_rpc_error(
            stream,
            id,
            -32600,
            "Duplicate active request id in MCP session",
            Some(session),
        );
    };
    if active_request.state == ActiveRequestState::CancellationRequested {
        cancellation.cancel();
    }
    project_filesystem_task(current_task, kind, TaskExecutionState::Running);

    let result =
        run_workspace_filesystem_with_authority(workspace_authority, arguments, cancellation);
    requests.remove(&registry_key);
    match result {
        Ok(result) => {
            finish_filesystem_task(current_task, kind, None);
            finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(stream, id, result, Some(session)),
            )
        }
        Err(error) => {
            let terminal = if error.code == FacadeErrorCode::ProcessCancelled {
                TaskExecutionState::Cancelled
            } else {
                TaskExecutionState::Failed
            };
            finish_filesystem_task(current_task, kind, Some(terminal));
            finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(stream, id, error.to_mcp_result(), Some(session)),
            )
        }
    }
}
