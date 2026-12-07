use super::*;

impl<A: WorkspaceRuntimeAdapter> AgentFacade<A> {
    pub(super) fn resume_coding_task(
        &mut self,
        mut checkpoint: WorkflowCheckpoint,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        if checkpoint.patch_inflight {
            return Err(FacadeError::new(
                FacadeErrorCode::SessionUnavailable,
                "coding task 的编辑步骤完成状态不可验证，已停止以避免重复编辑",
                false,
            ));
        }
        if checkpoint.completed {
            let state = match checkpoint.current_step.as_deref() {
                Some("cancelled") => "cancelled",
                Some("failed") => "failed",
                _ => "persisted",
            };
            return Ok(coding_checkpoint_result(
                &checkpoint,
                state,
                "Coding task is already terminal; no side effects were replayed",
            ));
        }
        if checkpoint.command_inflight && checkpoint.current_session_id.is_none() {
            return Err(FacadeError::new(
                FacadeErrorCode::SessionUnavailable,
                "coding task 的验证命令完成状态不可验证，已停止以避免重复执行",
                false,
            ));
        }
        let Some(session_id) = checkpoint.current_session_id.clone() else {
            let state = match checkpoint.current_step.as_deref() {
                Some("prepare") => "prepared",
                Some("edit") => "editing",
                Some("verify") => "verifying",
                Some("persist") => "persisted",
                Some("cancelled") => "cancelled",
                _ => "prepared",
            };
            return Ok(coding_checkpoint_result(
                &checkpoint,
                state,
                "Coding task resumed without replaying side effects",
            ));
        };

        let polled = match self.adapter.control_command(
            CommandControlAction::Poll,
            json!({"session_id":session_id,"wait_ms":0}),
            request_id,
        ) {
            Ok(result) => result,
            Err(error) if error.code == FacadeErrorCode::SessionUnavailable => self
                .adapter
                .durable_command_terminal(&session_id)
                .unwrap_or_else(|| error.to_mcp_result()),
            Err(error) => return Err(error),
        };
        let data = stable_data(&polled);
        match data.get("status").and_then(Value::as_str) {
            Some("running") => Ok(coding_checkpoint_result(
                &checkpoint,
                "verifying",
                "Verification session is still running",
            )),
            Some("completed") => {
                checkpoint.command_inflight = false;
                checkpoint.current_session_id = None;
                checkpoint.command_index = checkpoint.command_index.saturating_add(1);
                checkpoint.command_results.push(data.clone());
                if let Some(output_ref) = data.get("output_ref").and_then(Value::as_str) {
                    if !checkpoint
                        .output_refs
                        .iter()
                        .any(|value| value == output_ref)
                    {
                        checkpoint.output_refs.push(output_ref.to_string());
                    }
                }
                checkpoint.current_step = Some("verify".into());
                checkpoint.next_step = Some(
                    if checkpoint.command_index < checkpoint.verification_plan.len() {
                        "verify".into()
                    } else {
                        "persist".into()
                    },
                );
                persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                Ok(coding_checkpoint_result(
                    &checkpoint,
                    "verifying",
                    "Verification session completed; no next command was auto-started",
                ))
            }
            Some("failed" | "cancelled" | "timed_out" | "lost") => {
                let status = data
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("failed");
                checkpoint.command_inflight = false;
                checkpoint.current_session_id = None;
                checkpoint.failure =
                    Some(WorkflowFailure::new("verification_terminal", Some(status)));
                checkpoint.current_step = Some("verify".into());
                checkpoint.next_step = Some("verify".into());
                persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                Ok(coding_checkpoint_result(
                    &checkpoint,
                    "failed",
                    "Verification session ended unsuccessfully; no command was replayed",
                ))
            }
            _ => Err(FacadeError::new(
                FacadeErrorCode::SessionUnavailable,
                "coding task 验证会话状态不可恢复",
                false,
            )),
        }
    }

    pub(super) fn resume_agent_workflow(
        &mut self,
        mode: PermissionMode,
        request_id: Option<&Value>,
        request_task_id: &TaskId,
        owner_session: Option<&McpSessionId>,
        durable_task_id: Option<&str>,
        adoption_token: Option<&str>,
    ) -> Result<Value, FacadeError> {
        let stored = self.adapter.load_workflow_checkpoint()?.ok_or_else(|| {
            FacadeError::new(FacadeErrorCode::NotFound, "没有可恢复的工作流", false)
        })?;
        let mut checkpoint: WorkflowCheckpoint =
            serde_json::from_value(stored).map_err(workflow_checkpoint_error)?;
        if let Some(durable_task_id) = durable_task_id {
            if checkpoint.workflow_id != durable_task_id {
                return Err(FacadeError::new(
                    FacadeErrorCode::NotFound,
                    "指定的 durable workflow 不存在或已回收",
                    false,
                ));
            }
        }
        if checkpoint.owner_session_id.as_deref() != owner_session.map(McpSessionId::as_str) {
            let Some(owner_session) = owner_session.filter(|_| durable_task_id.is_some()) else {
                return Err(FacadeError::new(
                    FacadeErrorCode::TaskNotOwned,
                    "工作流不属于当前 MCP Session；重连后必须使用 prepare 返回的 task_id",
                    false,
                ));
            };
            if !workflow_adoption_token_matches(&checkpoint, adoption_token) {
                return Err(FacadeError::new(
                    FacadeErrorCode::TaskNotOwned,
                    "workflow transfer requires its adoption_token",
                    false,
                ));
            }
            self.adapter.transfer_workflow_executions(
                &TaskId::new(checkpoint.workflow_id.clone()),
                owner_session,
            )?;
            checkpoint.owner_session_id = Some(owner_session.to_string());
            persist_agent_checkpoint(&self.adapter, &checkpoint)?;
        }
        let original = workflow_object_args(&checkpoint.arguments)?;
        let action = required_string(&original, "action")?;
        if action == "resume" {
            return Err(invalid_argument());
        }
        let policy_arguments = workflow_value(&checkpoint.arguments)?;
        if !self
            .policy
            .decide_public(mode, "agent_workflow", &policy_arguments)
            .allowed
        {
            return Err(FacadeError::new(
                FacadeErrorCode::CapabilityDenied,
                "当前权限模式不能恢复该工作流",
                false,
            ));
        }
        if checkpoint.is_coding_task() {
            ensure_coding_git_baseline(&mut self.adapter, &checkpoint, request_id)?;
            if checkpoint.current_session_id.is_none()
                && !checkpoint.command_inflight
                && !checkpoint.patch_inflight
                && !checkpoint.completed
            {
                if let Some(next_phase @ ("verify" | "persist")) = checkpoint.next_step.as_deref() {
                    let mut synthesized = Map::new();
                    synthesized.insert("action".into(), Value::String(action.to_string()));
                    synthesized.insert("phase".into(), Value::String(next_phase.to_string()));
                    synthesized.insert(
                        "task_id".into(),
                        Value::String(checkpoint.workflow_id.clone()),
                    );
                    let synthesized_value = Value::Object(synthesized.clone());
                    if !self
                        .policy
                        .decide_public(mode, "agent_workflow", &synthesized_value)
                        .allowed
                    {
                        return Err(FacadeError::new(
                            FacadeErrorCode::CapabilityDenied,
                            "当前权限模式不能继续 coding task 的下一阶段",
                            false,
                        ));
                    }
                    return self.coding_agent_workflow_phase(
                        mode,
                        action,
                        next_phase,
                        &synthesized,
                        &WorkflowCallContext {
                            request_id,
                            task_id: request_task_id,
                            owner_session,
                        },
                    );
                }
            }
            return self.resume_coding_task(checkpoint, request_id);
        }
        if checkpoint.completed {
            let state = match checkpoint.current_step.as_deref() {
                Some("cancelled") => "cancelled",
                Some("failed") => "failed",
                _ => "completed",
            };
            return Ok(stable_success(
                json!({
                    "action":"resume",
                    "workflow_id":checkpoint.workflow_id,
                    "objective":original.get("objective").and_then(Value::as_str),
                    "state":state,
                    "failure":checkpoint.failure
                }),
                "Agent workflow is already terminal; no side effects were replayed",
            ));
        }
        if checkpoint.directory_inflight || checkpoint.patch_inflight {
            return Err(FacadeError::new(
                FacadeErrorCode::SessionUnavailable,
                "工作流包含完成状态不可验证的文件步骤，已停止以避免重复执行",
                false,
            ));
        }
        if checkpoint.command_inflight && checkpoint.current_session_id.is_none() {
            return Err(FacadeError::new(
                FacadeErrorCode::SessionUnavailable,
                "工作流包含完成状态不可验证的命令步骤，已停止以避免重复执行",
                false,
            ));
        }

        let patch = original.get("patch").and_then(Value::as_str);
        let project_path = original.get("path").and_then(Value::as_str).unwrap_or(".");
        let mut project = self.adapter.project_context(project_path)?;
        let selected_path = project
            .get("selected_path")
            .and_then(Value::as_str)
            .ok_or_else(|| FacadeError::new(FacadeErrorCode::Internal, "项目上下文无效", false))?
            .to_string();
        let directory_changes = parse_directory_changes(&original)?;
        let commands = original
            .get("commands")
            .map(|value| value.as_array().ok_or_else(invalid_argument))
            .transpose()?
            .cloned()
            .unwrap_or_default();
        if checkpoint.directory_index > directory_changes.len()
            || checkpoint.command_index > commands.len()
        {
            return Err(workflow_checkpoint_error(
                "checkpoint progress out of range",
            ));
        }

        let workspace = self.adapter.workspace_context(request_id)?;
        let git_before = self.adapter.git_workflow(
            GitWorkflowAction::Status,
            json!({"path":selected_path}),
            request_id,
        )?;
        if let Some(project_object) = project.as_object_mut() {
            let git_data = stable_data(&git_before);
            project_object.insert(
                "is_repo".into(),
                git_data
                    .get("is_repo")
                    .cloned()
                    .unwrap_or(Value::Bool(false)),
            );
            project_object.insert(
                "repository_root".into(),
                git_data
                    .get("repository_root")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
        }

        if let Some(session_id) = checkpoint.current_session_id.clone() {
            let polled = match self.adapter.control_command(
                CommandControlAction::Poll,
                json!({"session_id":session_id,"wait_ms":0}),
                request_id,
            ) {
                Ok(result) => result,
                Err(error) if error.code == FacadeErrorCode::SessionUnavailable => self
                    .adapter
                    .durable_command_terminal(&session_id)
                    .unwrap_or_else(|| error.to_mcp_result()),
                Err(error) => return Err(error),
            };
            if polled.get("isError").and_then(Value::as_bool) == Some(true) {
                return Ok(polled);
            }
            let data = stable_data(&polled);
            match data.get("status").and_then(Value::as_str) {
                Some("running") => {
                    return Ok(stable_success(
                        json!({
                            "action":"resume",
                            "workflow_id":checkpoint.workflow_id,
                            "objective":original.get("objective").and_then(Value::as_str),
                            "state":"running",
                            "workspace":stable_data(&workspace),
                            "project":project,
                            "git_before":stable_data(&git_before),
                            "patch_applied":checkpoint.patch_applied,
                            "directory_changes":checkpoint.directory_results,
                            "commands":checkpoint.command_results,
                            "current_execution":data
                        }),
                        "Agent workflow command is still running",
                    ));
                }
                Some("completed") => {
                    checkpoint.command_inflight = false;
                    checkpoint.current_session_id = None;
                    checkpoint.command_index = checkpoint.command_index.saturating_add(1);
                    checkpoint.command_results.push(data);
                    persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                }
                _ => {
                    return Err(FacadeError::new(
                        FacadeErrorCode::SessionUnavailable,
                        "工作流命令状态不可恢复",
                        false,
                    ));
                }
            }
        }

        for (index, (directory_action, directory_path)) in directory_changes
            .iter()
            .enumerate()
            .skip(checkpoint.directory_index)
        {
            checkpoint.current_step = Some(format!(
                "directory {}/{}",
                index + 1,
                directory_changes.len()
            ));
            checkpoint.next_step = Some(
                if index + 1 < directory_changes.len() {
                    "directory"
                } else if patch.is_some_and(|_| !checkpoint.patch_applied) {
                    "patch"
                } else if checkpoint.command_index < commands.len() {
                    "command"
                } else {
                    "complete"
                }
                .into(),
            );
            checkpoint.directory_inflight = true;
            persist_agent_checkpoint(&self.adapter, &checkpoint)?;
            let result = self
                .adapter
                .apply_directory_change(directory_action, directory_path)?;
            checkpoint.directory_inflight = false;
            checkpoint.directory_index = index + 1;
            checkpoint.directory_results.push(result);
            persist_agent_checkpoint(&self.adapter, &checkpoint)?;
        }

        if let Some(patch) = patch.filter(|_| !checkpoint.patch_applied) {
            if !public_patch_targets_valid(patch) {
                return Err(FacadeError::new(
                    FacadeErrorCode::WorkspaceDenied,
                    "补丁目标不在当前工作区内",
                    false,
                ));
            }
            checkpoint.current_step = Some("patch".into());
            checkpoint.next_step = Some(
                if checkpoint.command_index < commands.len() {
                    "command"
                } else {
                    "complete"
                }
                .into(),
            );
            checkpoint.patch_inflight = true;
            persist_agent_checkpoint(&self.adapter, &checkpoint)?;
            self.adapter
                .apply_workflow_patch(json!({"patch":patch,"dry_run":false}), request_id)?;
            checkpoint.patch_inflight = false;
            checkpoint.patch_applied = true;
            persist_agent_checkpoint(&self.adapter, &checkpoint)?;
        }

        for (index, command) in commands.iter().enumerate().skip(checkpoint.command_index) {
            if checkpoint.redacted_stdin_command_indices.contains(&index) {
                return Err(FacadeError::new(
                    FacadeErrorCode::SessionUnavailable,
                    "durable workflow omitted sensitive stdin; start a new workflow to execute this pending command",
                    false,
                ));
            }
            let command = command.as_object().ok_or_else(invalid_argument)?;
            let text = required_string(command, "command")?;
            let shell: ShellSelector = serde_json::from_value(
                command
                    .get("shell")
                    .cloned()
                    .unwrap_or_else(|| Value::String("auto".into())),
            )
            .map_err(|_| invalid_argument())?;
            let workdir = command
                .get("workdir")
                .and_then(Value::as_str)
                .unwrap_or(".");
            if !workspace_relative_path_valid(workdir) {
                return Err(FacadeError::new(
                    FacadeErrorCode::WorkspaceDenied,
                    "工作区路径参数无效",
                    false,
                ));
            }
            let effective_workdir =
                resolve_project_workdir(&self.adapter, &selected_path, workdir)?;
            checkpoint.current_step = Some(format!("command {}/{}", index + 1, commands.len()));
            checkpoint.next_step = Some(
                if index + 1 < commands.len() {
                    "command"
                } else {
                    "complete"
                }
                .into(),
            );
            checkpoint.command_inflight = true;
            checkpoint.current_session_id = None;
            persist_agent_checkpoint(&self.adapter, &checkpoint)?;
            let result = self.adapter.execute_shell(
                ShellCommandRequest {
                    execution: ShellExecutionSpec {
                        shell,
                        command: text.to_string(),
                        cwd: effective_workdir,
                        timeout_ms: command
                            .get("timeout_ms")
                            .and_then(Value::as_u64)
                            .unwrap_or(30_000),
                        max_output_bytes: command
                            .get("max_output_bytes")
                            .and_then(Value::as_u64)
                            .unwrap_or(65_536) as usize,
                    },
                    yield_time_ms: command
                        .get("yield_time_ms")
                        .and_then(Value::as_u64)
                        .unwrap_or(10_000),
                    stdin: command
                        .get("stdin")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    owner_task_id: Some(checkpoint.workflow_id.clone()),
                    owner_session: owner_session.cloned(),
                },
                request_id,
            )?;
            if result.get("isError").and_then(Value::as_bool) == Some(true) {
                self.adapter.clear_workflow_checkpoint()?;
                return Ok(result);
            }
            let data = stable_data(&result);
            if data.get("status").and_then(Value::as_str) == Some("running") {
                let session_id = data
                    .get("session_id")
                    .and_then(Value::as_str)
                    .ok_or_else(command_state_internal_error)?;
                checkpoint.current_session_id = Some(session_id.to_string());
                persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                let mut commands = checkpoint.command_results.clone();
                commands.push(data);
                return Ok(stable_success(
                    json!({
                        "action":"resume",
                        "workflow_id":checkpoint.workflow_id,
                        "objective":original.get("objective").and_then(Value::as_str),
                        "state":"running",
                        "workspace":stable_data(&workspace),
                        "project":project,
                        "git_before":stable_data(&git_before),
                        "patch_applied":checkpoint.patch_applied,
                        "directory_changes":checkpoint.directory_results,
                        "commands":commands
                    }),
                    "Agent workflow command is running",
                ));
            }
            checkpoint.command_inflight = false;
            checkpoint.current_session_id = None;
            checkpoint.command_index = index + 1;
            checkpoint.command_results.push(data);
            persist_agent_checkpoint(&self.adapter, &checkpoint)?;
        }

        let git_after = self.adapter.git_workflow(
            GitWorkflowAction::Status,
            json!({"path":selected_path}),
            request_id,
        )?;
        self.adapter.clear_workflow_checkpoint()?;
        Ok(stable_success(
            json!({
                "action":"resume",
                "workflow_id":checkpoint.workflow_id,
                "objective":original.get("objective").and_then(Value::as_str),
                "state":"completed",
                "workspace":stable_data(&workspace),
                "project":project,
                "git_before":stable_data(&git_before),
                "git_after":stable_data(&git_after),
                "patch_applied":checkpoint.patch_applied,
                "directory_changes":checkpoint.directory_results,
                "commands":checkpoint.command_results
            }),
            "Agent workflow resumed and completed",
        ))
    }
}
