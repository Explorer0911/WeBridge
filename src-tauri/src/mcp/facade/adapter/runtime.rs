use super::*;

impl WorkspaceRuntimeAdapter for CodingToolsRuntimeAdapter {
    fn negotiate(&mut self) -> Result<(), FacadeError> {
        self.validate_workspace_identity()?;
        let catalog = self.runtime.list_tools().map_err(normalize_runtime_error)?;
        validate_runtime_capabilities(&catalog)?;
        let probe = self.private_call("get_default_cwd", json!({}), None)?;
        validate_workspace_context_probe(&probe, &self.workspace)?;
        let structured = probe
            .get("structuredContent")
            .and_then(Value::as_object)
            .ok_or_else(runtime_capability_mismatch)?;
        let default_cwd = structured
            .get("default_cwd")
            .and_then(Value::as_str)
            .ok_or_else(runtime_capability_mismatch)?
            .to_string();
        let runtime_discovery = self.runtime_discovery();
        let git_status = self
            .git_workflow(GitWorkflowAction::Status, json!({"path":default_cwd}), None)
            .ok();
        let mut project_discovery = compact_project_discovery(
            &self.workspace,
            &self.workspace_authority,
            &default_cwd,
            git_status.as_ref(),
            &runtime_discovery,
        );
        if let Some(object) = project_discovery.as_object_mut() {
            if let Ok(context) =
                ContextService::with_authority(self.workspace_authority.clone(), &default_cwd)
            {
                let metadata = context.discovery_metadata();
                object.insert(
                    "important_files".into(),
                    metadata
                        .get("important_files")
                        .cloned()
                        .unwrap_or_else(|| json!([])),
                );
                object.insert(
                    "instructions".into(),
                    metadata
                        .get("instructions")
                        .cloned()
                        .unwrap_or_else(|| json!([])),
                );
            }
            let git_root = git_status
                .as_ref()
                .map(stable_data)
                .and_then(|data| data.get("repository_root").cloned())
                .unwrap_or(Value::Null);
            object.insert("git_root".into(), git_root);
        }
        self.cached_project_discovery = Some(project_discovery);
        self.cached_default_cwd = Some(default_cwd);
        Ok(())
    }

    fn validate_workspace_identity(&self) -> Result<(), FacadeError> {
        self.workspace_authority
            .input_path(".")
            .map_err(normalize_path_authority_error)?;
        self.workspace_lifetime_pin
            .validate_current()
            .map_err(normalize_path_authority_error)
    }

    fn workspace_context(&mut self, _request_id: Option<&Value>) -> Result<Value, FacadeError> {
        let default_cwd = self
            .cached_default_cwd
            .clone()
            .ok_or_else(runtime_capability_mismatch)?;
        let health = self.live_runtime_health()?;
        let mut data = json!({
            "api_version": AGENT_API_VERSION,
            "facade_revision": AGENT_API_REVISION,
            "workspace": self.workspace.to_string_lossy(),
            "default_cwd": default_cwd,
            "runtime": health.state.as_str(),
            "runtime_health": {
                "root_process_alive": health.root_process_alive,
                "authenticated_mcp": health.authenticated_mcp,
                "fault": health.fault.as_ref().map(runtime_fault_name)
            },
            "coding_profile": "coding-agent-v1"
        });
        if let (Some(target), Some(discovery)) = (
            data.as_object_mut(),
            self.cached_project_discovery
                .as_ref()
                .and_then(Value::as_object),
        ) {
            for (key, value) in discovery {
                target.insert(key.clone(), value.clone());
            }
        }
        Ok(stable_success(data, "WeBridge workspace context ready"))
    }

    fn live_runtime_health(&mut self) -> Result<CodingRuntimeHealth, FacadeError> {
        let root_process_alive = match self.runtime.root_is_running() {
            Ok(value) => value,
            Err(error) => {
                let fault = error.runtime_fault();
                self.pending_runtime_fault = Some(fault.clone());
                return Ok(CodingRuntimeHealth {
                    state: CodingRuntimeHealthState::Fault,
                    root_process_alive: false,
                    authenticated_mcp: false,
                    fault: Some(fault),
                });
            }
        };
        if !root_process_alive {
            let fault = RuntimeFault::McpExited;
            self.pending_runtime_fault = Some(fault.clone());
            return Ok(CodingRuntimeHealth {
                state: CodingRuntimeHealthState::Fault,
                root_process_alive: false,
                authenticated_mcp: false,
                fault: Some(fault),
            });
        }
        match self.runtime.call_tool_with_request_id_and_timeout(
            "get_default_cwd",
            json!({}),
            None,
            std::time::Duration::from_millis(750),
        ) {
            Ok(raw) if validate_workspace_context_probe(&raw, &self.workspace).is_ok() => {
                Ok(CodingRuntimeHealth {
                    state: CodingRuntimeHealthState::Ready,
                    root_process_alive: true,
                    authenticated_mcp: true,
                    fault: None,
                })
            }
            Ok(_) => {
                let fault = RuntimeFault::ConfigurationInvalid;
                self.pending_runtime_fault = Some(fault.clone());
                Ok(CodingRuntimeHealth {
                    state: CodingRuntimeHealthState::Fault,
                    root_process_alive: true,
                    authenticated_mcp: false,
                    fault: Some(fault),
                })
            }
            Err(error) => {
                let state = match error {
                    CodingToolsRuntimeError::ConnectionUnavailable
                    | CodingToolsRuntimeError::HttpStatus(_)
                    | CodingToolsRuntimeError::HealthTimeout => {
                        CodingRuntimeHealthState::Recovering
                    }
                    _ => CodingRuntimeHealthState::Fault,
                };
                let fault = error.runtime_fault();
                self.pending_runtime_fault = Some(fault.clone());
                Ok(CodingRuntimeHealth {
                    state,
                    root_process_alive: true,
                    authenticated_mcp: false,
                    fault: Some(fault),
                })
            }
        }
    }

    fn take_runtime_fault(&mut self) -> Option<RuntimeFault> {
        self.pending_runtime_fault.take()
    }

    fn coding_context(&self, project_path: &str, objective: &str) -> Result<Value, FacadeError> {
        ContextService::with_authority(self.workspace_authority.clone(), project_path)
            .map_err(normalize_path_authority_error)
            .map(|service| service.prepare(objective))
    }

    fn coding_verification_plan(&self, project_path: &str) -> Result<Vec<Value>, FacadeError> {
        let planner =
            VerificationPlanner::with_authority(self.workspace_authority.clone(), project_path)
                .map_err(normalize_path_authority_error)?;
        planner
            .plan()
            .into_iter()
            .map(|step| serde_json::to_value(step).map_err(|_| command_state_internal_error()))
            .collect()
    }

    fn verify_coding_edit_preconditions(
        &self,
        expected: &Map<String, Value>,
    ) -> Result<(), FacadeError> {
        let expected = typed_expected_files(expected)?;
        CodingEditService::with_authority(self.workspace_authority.clone())
            .map_err(normalize_coding_edit_error)?
            .verify_expected_files(&expected)
            .map_err(normalize_coding_edit_error)
    }

    fn apply_coding_patch(
        &self,
        patch: &str,
        expected: &Map<String, Value>,
    ) -> Result<Vec<String>, FacadeError> {
        let expected = typed_expected_files(expected)?;
        CodingEditService::with_authority(self.workspace_authority.clone())
            .map_err(normalize_coding_edit_error)?
            .apply_patch(patch, &expected)
            .map_err(normalize_coding_edit_error)
    }

    fn runtime_discovery(&self) -> Value {
        let summary = self.shell_executor.discovery_summary();
        let core_version = summary.powershell_core_version.map(|version| {
            format!(
                "{}.{}.{}.{}",
                version.major, version.minor, version.patch, version.revision
            )
        });
        let auto_resolved = summary.auto_resolved.map(|kind| match kind {
            ResolvedShellKind::PowerShellCore => "pwsh",
            ResolvedShellKind::WindowsPowerShell => "windows_powershell",
            ResolvedShellKind::Cmd => "cmd",
        });
        json!({
            "shells": {
                "cmd":{"available":summary.cmd_available,"trusted":summary.cmd_available},
                "powershell_core":{"available":summary.powershell_core_available,"trusted":summary.powershell_core_available,"version":core_version},
                "windows_powershell":{"available":summary.windows_powershell_available,"trusted":summary.windows_powershell_available},
                "auto_resolved":auto_resolved
            },
            "git":{"available":true},
            "bundled_python":{"available":true},
            "bundled_node":{"available":false,"reason":"not_bundled"},
            "toolbox":self.toolbox.discovery()
        })
    }

    fn normalize_workspace_path(
        &self,
        path: &str,
        allow_missing_leaf: bool,
    ) -> Result<String, FacadeError> {
        self.normalized_workspace_path(path, allow_missing_leaf)
    }

    fn project_context(&self, path: &str) -> Result<Value, FacadeError> {
        let selected = self.resolve_existing_workspace_path(path)?;
        if !selected.is_dir() {
            return Err(FacadeError::new(
                FacadeErrorCode::InvalidArgument,
                "项目路径必须是目录",
                false,
            ));
        }
        Ok(json!({"selected_path":self.stable_workspace_relative_path(&selected)?}))
    }

    fn filesystem(&mut self, arguments: Value) -> Result<Value, FacadeError> {
        run_workspace_filesystem_with_authority(
            self.workspace_authority.clone(),
            arguments,
            FilesystemCancellation::default(),
        )
    }

    fn apply_directory_change(&mut self, action: &str, path: &str) -> Result<Value, FacadeError> {
        if !workspace_relative_path_valid(path) || path == "." {
            return Err(FacadeError::new(
                FacadeErrorCode::WorkspaceDenied,
                "目录路径必须位于当前工作区内",
                false,
            ));
        }
        let service = FilesystemService::from_authority(self.workspace_authority.clone())
            .map_err(normalize_filesystem_error)?;
        match action {
            "create_directory" => {
                let result = service
                    .create_directory(path)
                    .map_err(normalize_filesystem_error)?;
                Ok(json!({"action":action,"path":result.path,"changed":result.changed}))
            }
            "remove_empty_directory" => {
                let result = service
                    .remove_empty_directory(path)
                    .map_err(normalize_filesystem_error)?;
                Ok(json!({"action":action,"path":result.path,"changed":result.changed}))
            }
            _ => Err(invalid_argument()),
        }
    }

    fn execute_shell(
        &mut self,
        mut request: ShellCommandRequest,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        let normalized_cwd = self
            .normalized_workspace_path(request.execution.cwd.to_string_lossy().as_ref(), false)?;
        let resolved_cwd = self.resolve_existing_workspace_path(&normalized_cwd)?;
        if !resolved_cwd.is_dir() {
            return Err(FacadeError::new(
                FacadeErrorCode::InvalidArgument,
                "工作目录必须是目录",
                false,
            ));
        }
        request.execution.cwd = PathBuf::from(normalized_cwd);
        let selector = request.execution.shell;
        let started_public = self.public_commands.start_session(
            &self.executions,
            request.owner_task_id.clone(),
            request.owner_session.clone(),
        )?;
        let public_session_id = started_public.public_session_id;
        let adoption_token = started_public.adoption_token;
        let outcome = (|| {
            let invocation = self
                .shell_executor
                .runtime_invocation(&request.execution)
                .map_err(|error| normalize_shell_error(error, selector))?;
            let mut private = json!({
                "cmd": invocation.command_line,
                "workdir": request.execution.cwd,
                "timeout_ms": request.execution.timeout_ms,
                "yield_time_ms": request.yield_time_ms,
                "max_output_bytes": request.execution.max_output_bytes,
                "verbosity":"full",
                "env":{
                    "COMSPEC":invocation.comspec.to_string_lossy(),
                    "WEBRIDGE_OUTPUT_ENCODING":invocation.output_encoding,
                    "PATH":self.toolbox.child_path(),
                    "NoDefaultCurrentDirectoryInExePath":"1"
                }
            });
            if let Some(stdin) = request.stdin {
                private["stdin"] = Value::String(stdin);
            }
            let raw = self.private_call_with_timeout(
                "exec_command",
                private,
                request_id,
                command_transport_timeout(request.yield_time_ms),
            )?;
            if let Some(private_session_id) = raw
                .get("structuredContent")
                .and_then(Value::as_object)
                .and_then(|object| object.get("session_id"))
                .and_then(Value::as_str)
            {
                self.public_commands.bind_private_session(
                    &self.executions,
                    &public_session_id,
                    private_session_id,
                )?;
            }
            let mut result = self.normalize_command_result(&raw, &public_session_id, None)?;
            if let Some(data) = result
                .pointer_mut("/structuredContent/data")
                .and_then(Value::as_object_mut)
            {
                data.insert(
                    "adoption_token".into(),
                    Value::String(adoption_token.expose().to_string()),
                );
            }
            Ok(result)
        })();
        match outcome {
            Ok(result) => Ok(result),
            Err(error) => {
                self.public_commands.mark_error_terminal(
                    &public_session_id,
                    &error,
                    &self.executions,
                )?;
                Err(error)
            }
        }
    }

    fn authorize_command_resource(
        &self,
        action: CommandControlAction,
        arguments: &Map<String, Value>,
        owner: &McpSessionId,
    ) -> Result<(), FacadeError> {
        if action == CommandControlAction::Read {
            let output_ref = required_string(arguments, "output_ref")?;
            return self
                .public_commands
                .output_owned_by(output_ref, owner, &self.executions)
                .then_some(())
                .ok_or_else(|| {
                    FacadeError::new(
                        FacadeErrorCode::OutputNotFound,
                        "output handle is unavailable to the current MCP session",
                        false,
                    )
                });
        }
        let public_session = required_string(arguments, "session_id")?;
        let execution = self
            .executions
            .execution_for_public_session(&PublicSessionId::new(public_session))
            .ok_or_else(session_unavailable)?;
        if execution.owner_session.as_ref() == Some(owner) {
            Ok(())
        } else {
            Err(FacadeError::new(
                FacadeErrorCode::TaskNotOwned,
                "command session is not owned by the current MCP session",
                false,
            ))
        }
    }

    fn transfer_workflow_executions(
        &self,
        task_id: &TaskId,
        owner: &McpSessionId,
    ) -> Result<(), FacadeError> {
        self.executions
            .transfer_orphaned_workflow_executions(task_id, owner)
            .map_err(normalize_execution_registry_error)
    }

    fn control_command(
        &mut self,
        action: CommandControlAction,
        arguments: Value,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        let object = arguments.as_object().ok_or_else(invalid_argument)?;
        if action == CommandControlAction::Read {
            let public_output_ref = required_string(object, "output_ref")?;
            let stream = object
                .get("stream")
                .and_then(Value::as_str)
                .unwrap_or("stdout");
            let retained_stream = self
                .public_commands
                .output_stream(public_output_ref)
                .ok_or_else(|| {
                    FacadeError::new(
                        FacadeErrorCode::OutputNotFound,
                        "输出句柄不存在或已超过保留期",
                        false,
                    )
                    .with_details(json!({"output_ref":public_output_ref}))
                })?;
            if stream != retained_stream {
                return Err(FacadeError::new(
                    FacadeErrorCode::InvalidArgument,
                    "stream 与 output_ref 所属输出流不一致",
                    false,
                )
                .with_details(json!({
                    "field":"stream",
                    "output_ref":public_output_ref,
                    "expected":retained_stream,
                    "actual":stream
                })));
            }
            if let Some((_retained_stream, content)) =
                self.public_commands.local_output(public_output_ref)
            {
                return public_local_output_page(
                    public_output_ref,
                    stream,
                    &content,
                    object.get("offset").and_then(Value::as_u64).unwrap_or(0),
                    object
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(65_536),
                );
            }
            let private_output_ref = self
                .public_commands
                .private_output(public_output_ref)
                .ok_or_else(|| {
                    FacadeError::new(
                        FacadeErrorCode::OutputNotFound,
                        "输出句柄不存在或已超过保留期",
                        false,
                    )
                    .with_details(json!({"output_ref":public_output_ref}))
                })?;
            if stream == "stderr" {
                let raw = self.private_call(
                    "read_output",
                    json!({"output_ref":private_output_ref,"stream":"stderr","offset":0,"limit":1048576}),
                    request_id,
                )?;
                return public_stderr_page(
                    &raw,
                    public_output_ref,
                    object.get("offset").and_then(Value::as_u64).unwrap_or(0),
                    object
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(65_536),
                );
            }
            let mut private = Map::new();
            private.insert("output_ref".into(), Value::String(private_output_ref));
            for key in ["stream", "offset", "limit"] {
                if let Some(value) = object.get(key) {
                    private.insert(key.into(), value.clone());
                }
            }
            let raw = self.private_call("read_output", Value::Object(private), request_id)?;
            return Ok(Self::normalize_read_output(&raw, public_output_ref));
        }

        let public_session_id = required_string(object, "session_id")?.to_string();
        if action == CommandControlAction::Poll {
            if let Some(terminal) = self.durable_command_terminal(&public_session_id) {
                return Ok(self
                    .public_commands
                    .terminal_with_pending(&public_session_id, terminal));
            }
            if let Some(running) = self
                .public_commands
                .running_with_pending(&public_session_id)
            {
                return Ok(running);
            }
        } else if self.durable_command_terminal(&public_session_id).is_some() {
            return Err(session_unavailable());
        }
        let private_session_id = self
            .public_commands
            .private_session(&self.executions, &public_session_id)
            .ok_or_else(session_unavailable)?;
        let public_session_key = PublicSessionId::new(public_session_id.clone());
        if action == CommandControlAction::Kill {
            let signal = object
                .get("signal")
                .and_then(Value::as_str)
                .unwrap_or("TERM");
            self.executions
                .request_cancellation(&public_session_key, signal)
                .map_err(normalize_execution_registry_error)?;
        }
        let mut private = Map::new();
        private.insert("session_id".into(), Value::String(private_session_id));
        let private_name = match action {
            CommandControlAction::Poll => {
                private.insert("chars".into(), Value::String(String::new()));
                private.insert(
                    "yield_time_ms".into(),
                    Value::from(object.get("wait_ms").and_then(Value::as_u64).unwrap_or(0)),
                );
                private.insert("verbosity".into(), Value::String("full".into()));
                "write_stdin"
            }
            CommandControlAction::Write => {
                let chars = object
                    .get("chars")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(invalid_argument)?;
                private.insert("chars".into(), Value::String(chars.to_string()));
                private.insert(
                    "yield_time_ms".into(),
                    Value::from(object.get("wait_ms").and_then(Value::as_u64).unwrap_or(0)),
                );
                private.insert("verbosity".into(), Value::String("full".into()));
                "write_stdin"
            }
            CommandControlAction::Kill => {
                if let Some(signal) = object.get("signal") {
                    private.insert("signal".into(), signal.clone());
                }
                if let Some(wait_ms) = object.get("wait_ms") {
                    private.insert("wait_ms".into(), wait_ms.clone());
                }
                private.insert("verbosity".into(), Value::String("full".into()));
                "kill_session"
            }
            CommandControlAction::Read => unreachable!(),
        };
        let pending =
            if action == CommandControlAction::Write || action == CommandControlAction::Kill {
                self.public_commands.take_pending(&public_session_id)
            } else {
                String::new()
            };
        let call = match action {
            CommandControlAction::Poll | CommandControlAction::Write => {
                let wait_ms = object
                    .get("wait_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .min(30_000);
                self.private_call_with_timeout(
                    private_name,
                    Value::Object(private),
                    request_id,
                    command_control_transport_timeout(wait_ms),
                )
            }
            CommandControlAction::Kill => {
                let wait_ms = object
                    .get("wait_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(5_000)
                    .min(30_000);
                self.private_call_with_timeout(
                    private_name,
                    Value::Object(private),
                    request_id,
                    command_control_transport_timeout(wait_ms),
                )
            }
            CommandControlAction::Read => unreachable!(),
        };
        match call {
            Ok(raw) => {
                let result =
                    self.normalize_command_result(&raw, &public_session_id, Some(action))?;
                Ok(command_result_prepend_output(result, pending))
            }
            Err(error) => {
                self.public_commands
                    .append_pending(&public_session_id, &pending);
                let cancellation_signal = self.executions.cancellation_signal(&public_session_key);
                if matches!(
                    error.code,
                    FacadeErrorCode::SessionUnavailable | FacadeErrorCode::RuntimeUnavailable
                ) && cancellation_signal.is_some()
                {
                    self.public_commands.mark_terminal(
                        &public_session_id,
                        stable_success(
                            json!({
                                "status":"cancelled",
                                "session_id":public_session_id,
                                "signal":cancellation_signal,
                                "output":""
                            }),
                            "Command cancelled",
                        ),
                        &self.executions,
                    )?;
                    let terminal = self
                        .durable_command_terminal(&public_session_id)
                        .ok_or_else(command_state_internal_error)?;
                    return Ok(self
                        .public_commands
                        .terminal_with_pending(&public_session_id, terminal));
                }
                if error.code != FacadeErrorCode::OperationTimedOut {
                    if action == CommandControlAction::Kill {
                        self.executions.clear_cancellation(&public_session_key);
                    }
                    self.public_commands.mark_error_terminal(
                        &public_session_id,
                        &error,
                        &self.executions,
                    )?;
                }
                Err(error)
            }
        }
    }

    fn git_workflow(
        &mut self,
        action: GitWorkflowAction,
        mut arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        let normalized_project = match arguments.get("path").and_then(Value::as_str) {
            Some(path) => self.normalized_workspace_path(path, false)?,
            None => ".".to_string(),
        };
        arguments["path"] = Value::String(normalized_project.clone());
        if let Some(paths) = arguments.get_mut("paths").and_then(Value::as_array_mut) {
            for path_value in paths {
                let path = path_value.as_str().ok_or_else(invalid_argument)?;
                let qualified = if normalized_project == "." {
                    PathBuf::from(path)
                } else {
                    Path::new(&normalized_project).join(path)
                };
                let qualified = qualified.to_string_lossy().replace('\\', "/");
                if !workspace_relative_path_valid(&qualified) {
                    return Err(FacadeError::new(
                        FacadeErrorCode::WorkspaceDenied,
                        "Git path filter is outside the selected repository",
                        false,
                    ));
                }
                *path_value = Value::String(qualified);
            }
        }
        let private_name = match action {
            GitWorkflowAction::Status => "git_status",
            GitWorkflowAction::Diff => "git_diff",
            GitWorkflowAction::Log => "git_log",
            GitWorkflowAction::Show => "git_show",
            GitWorkflowAction::Blame => "git_blame",
        };
        let raw =
            handle_git_tool_with_authority(&self.workspace_authority, private_name, &arguments)
                .or_else(|| {
                    (action == GitWorkflowAction::Status).then(|| {
                        json!({
                            "structuredContent": {
                                "is_repo": false,
                                "path": normalized_project,
                                "repository_root": null,
                                "branch": null,
                                "head": null,
                                "upstream": null,
                                "ahead": 0,
                                "behind": 0,
                                "clean": true,
                                "entries": [],
                                "truncated": false
                            },
                            "isError": false
                        })
                    })
                })
                .ok_or_else(runtime_capability_mismatch)?;
        if raw.get("isError").and_then(Value::as_bool) == Some(true)
            || raw
                .pointer("/structuredContent/ok")
                .and_then(Value::as_bool)
                == Some(false)
        {
            return Err(normalize_git_error(&raw));
        }
        Ok(normalize_git_success(action, &raw))
    }

    fn execute_document(&self, request: DocumentRequest) -> Result<DocumentResult, FacadeError> {
        DocumentService::with_authority(self.workspace_authority.clone())
            .map_err(normalize_document_error)?
            .execute(request)
            .map_err(normalize_document_error)
    }

    fn apply_workflow_patch(
        &mut self,
        arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        let object = object_args(&arguments)?;
        ensure_only_keys(object, &["patch", "dry_run"])?;
        let patch = required_string(object, "patch")?;
        if optional_bool(object, "dry_run", false)? {
            return Err(FacadeError::new(
                FacadeErrorCode::InvalidArgument,
                "dry_run is not supported on the committed document path",
                false,
            ));
        }
        let affected = CodingEditService::with_authority(self.workspace_authority.clone())
            .map_err(normalize_coding_edit_error)?
            .apply_patch_to_current(patch)
            .map_err(normalize_coding_edit_error)?;
        Ok(stable_success(
            json!({"applied":true,"affected_files":affected}),
            "Document workflow applied",
        ))
    }

    fn inspect_image(
        &mut self,
        arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        let object = arguments.as_object().ok_or_else(invalid_argument)?;
        let relative = required_string(object, "path")?;
        let bytes = FilesystemService::from_authority(self.workspace_authority.clone())
            .map_err(normalize_filesystem_error)?
            .read_bytes_bounded(relative, 10 * 1024 * 1024)
            .map_err(|error| match error {
                FilesystemError::NotFound | FilesystemError::Io => {
                    FacadeError::new(FacadeErrorCode::NotFound, "图像不可读", false)
                }
                other => normalize_filesystem_error(other),
            })?;
        let image = image::load_from_memory(&bytes).map_err(|_| {
            FacadeError::new(FacadeErrorCode::InvalidArgument, "图像格式不受支持", false)
        })?;
        let original_width = image.width();
        let original_height = image.height();
        let max_width = object
            .get("max_width")
            .and_then(Value::as_u64)
            .unwrap_or(original_width as u64) as u32;
        let max_height = object
            .get("max_height")
            .and_then(Value::as_u64)
            .unwrap_or(original_height as u64) as u32;
        let auto_resize = object
            .get("auto_resize")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let resized = auto_resize && (original_width > max_width || original_height > max_height);
        let image = if resized {
            image.resize(max_width, max_height, image::imageops::FilterType::Lanczos3)
        } else {
            image
        };
        let width = image.width();
        let height = image.height();
        let mut cursor = Cursor::new(Vec::new());
        image
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|_| {
                FacadeError::new(FacadeErrorCode::RuntimeUnavailable, "图像编码失败", false)
            })?;
        let encoded_bytes = cursor.into_inner();
        let max_bytes = object
            .get("max_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(10_485_760) as usize;
        if encoded_bytes.len() > max_bytes {
            return Err(FacadeError::new(
                FacadeErrorCode::OutputTruncated,
                "图像超过输出大小限制",
                false,
            ));
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(encoded_bytes);
        Ok(json!({
            "content":[{"type":"image","data":encoded,"mimeType":"image/png"}],
            "structuredContent":{"ok":true,"data":{
                "kind":"image",
                "path":relative,
                "mime_type":"image/png",
                "original_width":original_width,
                "original_height":original_height,
                "width":width,
                "height":height,
                "resized":resized
            }},
            "isError":false
        }))
    }

    fn root_is_running(&self) -> Result<Option<bool>, CodingToolsRuntimeError> {
        self.runtime.root_is_running().map(Some)
    }

    fn reap_command_sessions(&mut self) -> Result<(), FacadeError> {
        self.public_commands.reap_expired_mappings(&self.executions);
        match self.runtime.root_is_running() {
            Ok(true) => {}
            Ok(false) | Err(_) => {
                self.public_commands
                    .mark_all_running_lost(&self.executions)?;
                return Ok(());
            }
        }
        let running = self.public_commands.running_sessions(&self.executions);
        for (public_session_id, private_session_id) in running {
            let private = json!({
                "session_id": private_session_id,
                "chars": "",
                "yield_time_ms": 0,
                "max_output_bytes": 65536,
                "verbosity":"full"
            });
            match self.private_call("write_stdin", private, None) {
                Ok(raw) => {
                    let normalized = self.normalize_command_result(
                        &raw,
                        &public_session_id,
                        Some(CommandControlAction::Poll),
                    )?;
                    let delta = normalized
                        .pointer("/structuredContent/data/output")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    self.public_commands
                        .append_pending(&public_session_id, &delta);
                }
                Err(error) => {
                    self.public_commands.mark_error_terminal(
                        &public_session_id,
                        &error,
                        &self.executions,
                    )?;
                }
            }
        }
        self.executions
            .observe_all_running()
            .map_err(normalize_execution_registry_error)?;
        Ok(())
    }

    fn has_running_execution(&self) -> bool {
        self.public_commands.has_running_session(&self.executions)
    }

    fn load_workflow_checkpoint(&self) -> Result<Option<Value>, FacadeError> {
        self.workflow_checkpoint
            .load::<Value>()
            .map_err(workflow_checkpoint_error)?
            .map(|checkpoint| serde_json::to_value(checkpoint).map_err(workflow_checkpoint_error))
            .transpose()
    }

    fn save_workflow_checkpoint(&self, checkpoint: &Value) -> Result<(), FacadeError> {
        let checkpoint: WorkflowCheckpoint =
            serde_json::from_value(checkpoint.clone()).map_err(workflow_checkpoint_error)?;
        self.workflow_checkpoint
            .save(&checkpoint)
            .map_err(workflow_checkpoint_error)
    }

    fn clear_workflow_checkpoint(&self) -> Result<(), FacadeError> {
        self.workflow_checkpoint
            .clear()
            .map_err(workflow_checkpoint_error)
    }

    fn durable_command_terminal(&self, session_id: &str) -> Option<Value> {
        let execution = self
            .executions
            .execution_for_public_session(&PublicSessionId::new(session_id))?;
        let ExecutionState::Terminal(terminal) = execution.state else {
            return None;
        };
        let mut data = Map::new();
        data.insert("session_id".into(), Value::String(session_id.to_string()));
        data.insert(
            "execution_id".into(),
            Value::String(execution.id.to_string()),
        );
        data.insert(
            "status".into(),
            Value::String(terminal.outcome.as_str().to_string()),
        );
        if let Some(exit_code) = terminal.exit_code {
            data.insert("exit_code".into(), Value::from(exit_code));
        }
        if let Some(signal) = terminal.signal {
            data.insert("signal".into(), Value::String(signal));
        }
        let output_refs = self
            .public_commands
            .output_refs_by_stream(&terminal.output_refs);
        if !output_refs.is_empty() {
            if let Some(stdout) = output_refs.get("stdout").cloned() {
                data.insert("output_ref".into(), stdout);
            }
            data.insert("output_refs".into(), Value::Object(output_refs));
        }
        match terminal.outcome {
            TerminalOutcome::Completed => Some(stable_success(
                Value::Object(data),
                command_summary("completed"),
            )),
            TerminalOutcome::Failed | TerminalOutcome::Blocked => Some(stable_command_error(
                FacadeErrorCode::ProcessFailed,
                command_summary("failed"),
                data,
            )),
            TerminalOutcome::TimedOut => Some(stable_command_error(
                FacadeErrorCode::ProcessTimedOut,
                command_summary("timed_out"),
                data,
            )),
            TerminalOutcome::Cancelled => Some(stable_success(
                Value::Object(data),
                command_summary("cancelled"),
            )),
            TerminalOutcome::Lost => Some(stable_command_error(
                FacadeErrorCode::SessionUnavailable,
                "命令会话不可用",
                data,
            )),
        }
    }
}
