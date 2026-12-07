use super::*;

pub(crate) fn handle_administrator_filesystem(
    stream: &mut TcpStream,
    id: Value,
    session: &str,
    mode: PermissionMode,
    arguments: &Value,
    context: AdministratorFilesystemContext<'_>,
) -> Result<(), ()> {
    let AdministratorFilesystemContext {
        guard,
        workspace,
        privileged,
        current_task,
        requests,
        stopping,
    } = context;
    let execution_guard = guard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let request = match parse_filesystem_request(arguments) {
        Ok(request) => request,
        Err(error) => {
            let request_key = request_diagnostic_key(&id);
            record_mcp_request_start(&request_key, session, "filesystem");
            project_filesystem_task(
                current_task,
                TaskKind::ModifyFile,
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
    if let Err(FacadeCallError::Denied(denied)) =
        execution_guard.authorize_public_request(mode, "filesystem", arguments)
    {
        let request_key = request_diagnostic_key(&id);
        record_mcp_request_start(&request_key, session, "filesystem");
        project_filesystem_task(current_task, kind, TaskExecutionState::Blocked);
        current_task.project(CurrentTaskStatus::Idle);
        return finalize_special_handler_request(
            &request_key,
            session,
            write_rpc_result(stream, id, denied.to_mcp_result(), Some(session)),
        );
    }
    if let Err(error) = execution_guard.validate_workspace_identity() {
        let request_key = request_diagnostic_key(&id);
        record_mcp_request_start(&request_key, session, "filesystem");
        project_filesystem_task(current_task, kind, TaskExecutionState::Blocked);
        current_task.project(CurrentTaskStatus::Idle);
        return finalize_special_handler_request(
            &request_key,
            session,
            write_rpc_result(stream, id, error.to_mcp_result(), Some(session)),
        );
    }
    let workspace_authority = execution_guard.workspace_authority();
    let spec = match administrator_filesystem_spec(workspace, &workspace_authority, &request) {
        Ok(spec) => spec,
        Err(error) => {
            let request_key = request_diagnostic_key(&id);
            record_mcp_request_start(&request_key, session, "filesystem");
            project_filesystem_task(current_task, kind, TaskExecutionState::Blocked);
            current_task.project(CurrentTaskStatus::Idle);
            return finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(stream, id, error.to_mcp_result(), Some(session)),
            );
        }
    };
    drop(execution_guard);

    let request_key = request_diagnostic_key(&id);
    record_mcp_request_start(&request_key, session, "filesystem");
    let Some(privileged) = privileged else {
        finish_filesystem_task(
            current_task,
            kind,
            Some(TaskExecutionState::AwaitingAuthorization),
        );
        return finalize_special_handler_request(
            &request_key,
            session,
            write_rpc_result(stream, id, elevation_required_result(), Some(session)),
        );
    };
    if !matches!(privileged.state(), PrivilegeState::Active { .. }) {
        finish_filesystem_task(
            current_task,
            kind,
            Some(TaskExecutionState::AwaitingAuthorization),
        );
        return finalize_special_handler_request(
            &request_key,
            session,
            write_rpc_result(stream, id, elevation_required_result(), Some(session)),
        );
    }

    let generation = PRIVILEGED_REQUEST_GENERATION.fetch_add(1, Ordering::Relaxed);
    let broker_request_id = format!("mcp-filesystem-{generation:x}");
    let registry_key = request_key_from_json(McpSessionId::new(session), &id)
        .expect("validated downstream request id");
    let Ok(active_request) = activate_request_target(
        requests,
        &registry_key,
        RequestCancellationTarget::PrivilegedFilesystem(broker_request_id.clone()),
    ) else {
        return write_rpc_error(
            stream,
            id,
            -32600,
            "Duplicate active request id in MCP session",
            Some(session),
        );
    };
    let cancellation_already_requested =
        active_request.state == ActiveRequestState::CancellationRequested;
    project_filesystem_task(current_task, kind, TaskExecutionState::Running);

    if let Err(error) = privileged.start_structured_filesystem(broker_request_id.clone(), spec) {
        requests.remove(&registry_key);
        return match error {
            PrivilegedExecError::GateClosed(_) => {
                finish_filesystem_task(
                    current_task,
                    kind,
                    Some(TaskExecutionState::AwaitingAuthorization),
                );
                finalize_special_handler_request(
                    &request_key,
                    session,
                    write_rpc_result(stream, id, elevation_required_result(), Some(session)),
                )
            }
            PrivilegedExecError::Broker(_) => {
                finish_filesystem_task(current_task, kind, Some(TaskExecutionState::Failed));
                finalize_special_handler_request(
                    &request_key,
                    session,
                    write_rpc_result(
                        stream,
                        id,
                        privileged_filesystem_unavailable_result(),
                        Some(session),
                    ),
                )
            }
            PrivilegedExecError::Filesystem(code) => {
                let terminal = if code == AdministratorFilesystemErrorCode::Cancelled {
                    TaskExecutionState::Cancelled
                } else {
                    TaskExecutionState::Failed
                };
                finish_filesystem_task(current_task, kind, Some(terminal));
                finalize_special_handler_request(
                    &request_key,
                    session,
                    write_rpc_result(
                        stream,
                        id,
                        administrator_filesystem_error_result(code),
                        Some(session),
                    ),
                )
            }
        };
    }
    if cancellation_already_requested {
        let _ = privileged.cancel_structured_filesystem(broker_request_id.clone());
    }

    let filesystem = loop {
        if stopping.load(Ordering::Acquire) {
            let _ = privileged.cancel_structured_filesystem(broker_request_id.clone());
        }
        match privileged.poll_structured_filesystem(broker_request_id.clone()) {
            Ok(Some(result)) => break Ok(result),
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(error) => break Err(error),
        }
    };
    requests.remove(&registry_key);

    let filesystem = match filesystem {
        Ok(Ok(filesystem)) => filesystem,
        Ok(Err(code)) => {
            let terminal = if code == AdministratorFilesystemErrorCode::Cancelled {
                TaskExecutionState::Cancelled
            } else {
                TaskExecutionState::Failed
            };
            finish_filesystem_task(current_task, kind, Some(terminal));
            return finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(
                    stream,
                    id,
                    administrator_filesystem_error_result(code),
                    Some(session),
                ),
            );
        }
        Err(PrivilegedExecError::GateClosed(_)) => {
            finish_filesystem_task(
                current_task,
                kind,
                Some(TaskExecutionState::AwaitingAuthorization),
            );
            return finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(stream, id, elevation_required_result(), Some(session)),
            );
        }
        Err(PrivilegedExecError::Broker(_)) => {
            finish_filesystem_task(current_task, kind, Some(TaskExecutionState::Failed));
            return finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(
                    stream,
                    id,
                    privileged_filesystem_unavailable_result(),
                    Some(session),
                ),
            );
        }
        Err(PrivilegedExecError::Filesystem(code)) => {
            let terminal = if code == AdministratorFilesystemErrorCode::Cancelled {
                TaskExecutionState::Cancelled
            } else {
                TaskExecutionState::Failed
            };
            finish_filesystem_task(current_task, kind, Some(terminal));
            return finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(
                    stream,
                    id,
                    administrator_filesystem_error_result(code),
                    Some(session),
                ),
            );
        }
    };
    let data = match administrator_filesystem_result_data(filesystem) {
        Ok(data) => data,
        Err(error) => {
            finish_filesystem_task(current_task, kind, Some(TaskExecutionState::Failed));
            return finalize_special_handler_request(
                &request_key,
                session,
                write_rpc_result(stream, id, error.to_mcp_result(), Some(session)),
            );
        }
    };
    finish_filesystem_task(current_task, kind, None);
    finalize_special_handler_request(
        &request_key,
        session,
        write_rpc_result(
            stream,
            id,
            stable_success(data, "Filesystem operation completed"),
            Some(session),
        ),
    )
}

pub(crate) fn administrator_filesystem_spec(
    workspace: &Path,
    authority: &WorkspaceResolver,
    request: &FilesystemRequest,
) -> Result<AdministratorFilesystemSpec, FacadeError> {
    let mut workspace_fields = Vec::new();
    match request.action {
        FilesystemAction::Write => {
            if validate_workspace_side_path(
                authority,
                request.path.as_deref().expect("write path parsed"),
                true,
            )? {
                workspace_fields.push(AdministratorWorkspacePathField::Path);
            }
        }
        FilesystemAction::Copy | FilesystemAction::Move => {
            if validate_workspace_side_path(
                authority,
                request.source.as_deref().expect("copy/move source parsed"),
                false,
            )? {
                workspace_fields.push(AdministratorWorkspacePathField::Source);
            }
            if validate_workspace_side_path(
                authority,
                request
                    .destination
                    .as_deref()
                    .expect("copy/move destination parsed"),
                true,
            )? {
                workspace_fields.push(AdministratorWorkspacePathField::Destination);
            }
        }
        FilesystemAction::Patch => {}
        _ => {
            if validate_workspace_side_path(
                authority,
                request.path.as_deref().expect("filesystem path parsed"),
                false,
            )? {
                workspace_fields.push(AdministratorWorkspacePathField::Path);
            }
        }
    }

    let path = request
        .path
        .as_deref()
        .map(|path| administrator_absolute_path(authority, path))
        .transpose()?;
    let source = request
        .source
        .as_deref()
        .map(|path| administrator_absolute_path(authority, path))
        .transpose()?;
    let destination = request
        .destination
        .as_deref()
        .map(|path| administrator_absolute_path(authority, path))
        .transpose()?;
    for candidate in [&path, &source, &destination].into_iter().flatten() {
        if !FilesystemPathPolicy::allows(candidate) {
            return Err(FacadeError::new(
                FacadeErrorCode::PolicyDenied,
                "WeBridge 控制面路径禁止通过文件系统工具修改",
                false,
            ));
        }
    }

    let max_entries = u32::try_from(request.max_entries).map_err(|_| {
        FacadeError::new(FacadeErrorCode::InvalidArgument, "文件系统参数无效", false)
    })?;
    let max_results = u32::try_from(request.max_results).map_err(|_| {
        FacadeError::new(FacadeErrorCode::InvalidArgument, "文件系统参数无效", false)
    })?;
    let max_bytes = u32::try_from(request.max_bytes).map_err(|_| {
        FacadeError::new(FacadeErrorCode::InvalidArgument, "文件系统参数无效", false)
    })?;
    let workspace_bound = !workspace_fields.is_empty() || request.action == FilesystemAction::Patch;
    let workspace_identity = if !workspace_bound {
        None
    } else {
        Some(authority.workspace_identity_token().ok_or_else(|| {
            FacadeError::new(FacadeErrorCode::Internal, "工作区对象身份不可用", false)
        })?)
    };
    let spec = AdministratorFilesystemSpec {
        action: match request.action {
            FilesystemAction::List => AdministratorFilesystemAction::List,
            FilesystemAction::Stat => AdministratorFilesystemAction::Stat,
            FilesystemAction::Read => AdministratorFilesystemAction::Read,
            FilesystemAction::Write => AdministratorFilesystemAction::Write,
            FilesystemAction::Replace => AdministratorFilesystemAction::Replace,
            FilesystemAction::Patch => AdministratorFilesystemAction::Patch,
            FilesystemAction::Search => AdministratorFilesystemAction::Search,
            FilesystemAction::SearchContent => AdministratorFilesystemAction::SearchContent,
            FilesystemAction::Copy => AdministratorFilesystemAction::Copy,
            FilesystemAction::Move => AdministratorFilesystemAction::Move,
            FilesystemAction::Delete => AdministratorFilesystemAction::Delete,
            FilesystemAction::Hash => AdministratorFilesystemAction::Hash,
        },
        path,
        source,
        destination,
        workspace_root: workspace_bound.then(|| workspace.to_string_lossy().into_owned()),
        workspace_identity,
        workspace_fields,
        recursive: request.recursive,
        max_depth: request.max_depth,
        max_entries,
        max_results,
        offset: request.offset,
        max_bytes,
        content_base64: request
            .content
            .as_ref()
            .map(|content| base64::engine::general_purpose::STANDARD.encode(content)),
        expected_sha256: request.expected_sha256.clone(),
        old: request.old.clone(),
        new: request.new.clone(),
        patch: request.patch.clone(),
        expected_files: request
            .expected_files
            .as_ref()
            .map(|values| {
                values
                    .iter()
                    .filter_map(|(path, hash)| {
                        hash.as_str().map(|hash| (path.clone(), hash.to_string()))
                    })
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default(),
        pattern: request.pattern.clone(),
        case_sensitive: request.case_sensitive,
        max_file_bytes: u32::try_from(request.max_file_bytes).map_err(|_| {
            FacadeError::new(
                FacadeErrorCode::InvalidArgument,
                "invalid max_file_bytes",
                false,
            )
        })?,
        kind: request.kind.as_deref().map(|kind| match kind {
            "file" => AdministratorFilesystemKind::File,
            "directory" => AdministratorFilesystemKind::Directory,
            _ => unreachable!("filesystem parser restricts kind"),
        }),
        min_size: request.min_size,
        max_size: request.max_size,
        modified_after_ms: request.modified_after_ms,
        modified_before_ms: request.modified_before_ms,
        sort_by: match request.sort_by.as_str() {
            "path" => AdministratorFilesystemSortBy::Path,
            "size" => AdministratorFilesystemSortBy::Size,
            "modified" => AdministratorFilesystemSortBy::Modified,
            _ => unreachable!("filesystem parser restricts sort_by"),
        },
        sort_order: match request.sort_order.as_str() {
            "asc" => AdministratorFilesystemSortOrder::Asc,
            "desc" => AdministratorFilesystemSortOrder::Desc,
            _ => unreachable!("filesystem parser restricts sort_order"),
        },
        overwrite: request.overwrite,
        calculate_size: request.calculate_size,
    };
    spec.validate().map_err(|_| {
        FacadeError::new(FacadeErrorCode::InvalidArgument, "文件系统参数无效", false)
    })?;
    Ok(spec)
}

pub(crate) fn validate_workspace_side_path(
    authority: &WorkspaceResolver,
    path: &str,
    allow_missing_leaf: bool,
) -> Result<bool, FacadeError> {
    if !authority
        .input_is_within_execution_root(path)
        .map_err(normalize_path_authority_error)?
    {
        return Ok(false);
    }
    authority
        .resolve_workspace_path(Some(path), ".", allow_missing_leaf)
        .map_err(normalize_path_authority_error)?;
    Ok(true)
}

pub(crate) fn administrator_absolute_path(
    authority: &WorkspaceResolver,
    path: &str,
) -> Result<String, FacadeError> {
    let absolute = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        authority
            .input_path(path)
            .map_err(normalize_path_authority_error)?
    };
    Ok(absolute.to_string_lossy().into_owned())
}

pub(crate) fn administrator_filesystem_result_data(
    filesystem: AdministratorFilesystemResult,
) -> Result<Value, FacadeError> {
    let mut data = serde_json::to_value(filesystem)
        .map_err(|_| FacadeError::new(FacadeErrorCode::Internal, "文件系统结果投影失败", false))?;
    let object = data.as_object_mut().ok_or_else(|| {
        FacadeError::new(FacadeErrorCode::Internal, "文件系统结果投影失败", false)
    })?;
    object.remove("result_kind");
    object.remove("action");
    Ok(data)
}

pub(crate) fn administrator_filesystem_error_result(code: AdministratorFilesystemErrorCode) -> Value {
    let (code, message, retryable) = match code {
        AdministratorFilesystemErrorCode::InvalidArgument
        | AdministratorFilesystemErrorCode::LimitExceeded => (
            FacadeErrorCode::InvalidArgument,
            "文件系统参数无效或超过限制",
            false,
        ),
        AdministratorFilesystemErrorCode::NotFound => {
            (FacadeErrorCode::NotFound, "文件系统对象不存在", false)
        }
        AdministratorFilesystemErrorCode::OutsideAuthority => (
            FacadeErrorCode::WorkspaceDenied,
            "文件系统路径超出授权范围",
            false,
        ),
        AdministratorFilesystemErrorCode::AlreadyExists => (
            FacadeErrorCode::FileChanged,
            "目标文件系统对象已存在",
            false,
        ),
        AdministratorFilesystemErrorCode::FileChanged => (
            FacadeErrorCode::FileChanged,
            "目标文件自读取后已发生变化",
            false,
        ),
        AdministratorFilesystemErrorCode::PatchConflict => (
            FacadeErrorCode::PatchConflict,
            "编辑上下文与当前文件不匹配",
            false,
        ),
        AdministratorFilesystemErrorCode::AmbiguousMatch => {
            (FacadeErrorCode::AmbiguousMatch, "编辑匹配不唯一", false)
        }
        AdministratorFilesystemErrorCode::Cancelled => (
            FacadeErrorCode::ProcessCancelled,
            "文件系统操作已取消",
            true,
        ),
        AdministratorFilesystemErrorCode::Unsupported => (
            FacadeErrorCode::CapabilityDenied,
            "该文件系统对象类型不受支持",
            false,
        ),
        AdministratorFilesystemErrorCode::Io => {
            (FacadeErrorCode::Internal, "文件系统操作未完成", true)
        }
    };
    FacadeError::new(code, message, retryable).to_mcp_result()
}
