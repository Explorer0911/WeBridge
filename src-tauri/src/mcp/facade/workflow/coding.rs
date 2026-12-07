use super::*;

impl<A: WorkspaceRuntimeAdapter> AgentFacade<A> {
    pub(super) fn coding_agent_workflow_phase(
        &mut self,
        _mode: PermissionMode,
        action: &str,
        phase: &str,
        object: &Map<String, Value>,
        context: &WorkflowCallContext<'_>,
    ) -> Result<Value, FacadeError> {
        let WorkflowCallContext {
            request_id,
            task_id: request_task_id,
            owner_session,
        } = *context;
        match phase {
            "prepare" => {
                ensure_only_keys(object, &["action", "phase", "objective", "path"])?;
                ensure_checkpoint_slot_available(&self.adapter)?;
                let objective = required_string(object, "objective")?;
                if objective.trim().is_empty() {
                    return Err(invalid_argument());
                }
                let project_path = object.get("path").and_then(Value::as_str).unwrap_or(".");
                let project = self.adapter.project_context(project_path)?;
                let selected_path = project
                    .get("selected_path")
                    .and_then(Value::as_str)
                    .ok_or_else(command_state_internal_error)?
                    .to_string();
                let context = self.adapter.coding_context(&selected_path, objective)?;
                let verification_plan = self.adapter.coding_verification_plan(&selected_path)?;
                let git_before = self.adapter.git_workflow(
                    GitWorkflowAction::Status,
                    json!({"path":selected_path}),
                    request_id,
                )?;
                let mut checkpoint = WorkflowCheckpoint::new_coding(
                    request_task_id.to_string(),
                    Value::Object(object.clone()),
                    objective.to_string(),
                );
                let adoption_token = new_workflow_adoption_token();
                checkpoint.adoption_token_hash =
                    Some(hash_workflow_adoption_token(&adoption_token));
                checkpoint.owner_session_id = owner_session.map(ToString::to_string);
                checkpoint.files_read = context
                    .get("files_read")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                checkpoint.git_before = Some(stable_data(&git_before));
                checkpoint.verification_plan = verification_plan.clone().into_iter().collect();
                checkpoint.current_step = Some("prepare".into());
                checkpoint.next_step = Some("edit".into());
                persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                Ok(stable_success(
                    json!({
                        "action":action,
                        "phase":"prepare",
                        "workflow_id":checkpoint.workflow_id,
                        "task_id":checkpoint.workflow_id,
                        "adoption_token":adoption_token.expose(),
                        "objective":objective,
                        "state":"prepared",
                        "summary":"Coding task prepared",
                        "next_step":"edit",
                        "warnings":[],
                        "output_refs":[],
                        "project":project,
                        "context":context,
                        "verification_plan":verification_plan,
                        "git_before":checkpoint.git_before
                    }),
                    "Coding task prepared",
                ))
            }
            "edit" => {
                ensure_only_keys(
                    object,
                    &[
                        "action",
                        "phase",
                        "task_id",
                        "adoption_token",
                        "patch",
                        "expected_files",
                    ],
                )?;
                let task_id = required_string(object, "task_id")?;
                let patch = required_string(object, "patch")?;
                if !agent_action_allows_write(action) || !public_patch_targets_valid(patch) {
                    return Err(FacadeError::new(
                        FacadeErrorCode::WorkspaceDenied,
                        "补丁目标不在当前工作区内",
                        false,
                    ));
                }
                let empty_expected = Map::new();
                let expected = object
                    .get("expected_files")
                    .and_then(Value::as_object)
                    .unwrap_or(&empty_expected);
                let mut checkpoint = self.load_coding_checkpoint(
                    task_id,
                    action,
                    request_id,
                    owner_session,
                    object.get("adoption_token").and_then(Value::as_str),
                )?;
                if checkpoint.completed
                    || checkpoint.current_step.as_deref() != Some("prepare")
                    || checkpoint.next_step.as_deref() != Some("edit")
                    || checkpoint.patch_applied
                    || checkpoint.command_index != 0
                    || checkpoint.command_inflight
                    || checkpoint.current_session_id.is_some()
                {
                    return Err(FacadeError::new(
                        FacadeErrorCode::SessionUnavailable,
                        "coding task phase order requires prepare -> edit",
                        false,
                    ));
                }
                checkpoint.current_step = Some("edit".into());
                checkpoint.next_step = Some("verify".into());
                checkpoint.patch_inflight = true;
                persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                let modified_files = match self.adapter.apply_coding_patch(patch, expected) {
                    Ok(modified_files) => modified_files,
                    Err(error) => {
                        checkpoint.patch_inflight = false;
                        checkpoint.failure =
                            Some(WorkflowFailure::new(error.code.as_str(), None::<String>));
                        persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                        return Err(error);
                    }
                };
                checkpoint.patch_inflight = false;
                checkpoint.patch_applied = true;
                checkpoint.failure = None;
                for path in modified_files {
                    if !checkpoint.modified_files.contains(&path) {
                        checkpoint.modified_files.push(path);
                    }
                }
                persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                Ok(stable_success(
                    json!({
                        "action":action,
                        "phase":"edit",
                        "workflow_id":checkpoint.workflow_id,
                        "task_id":task_id,
                        "state":"editing",
                        "summary":"Coding edit applied",
                        "next_step":"verify",
                        "warnings":[],
                        "output_refs":checkpoint.output_refs,
                        "patch_applied":true,
                        "modified_files":checkpoint.modified_files
                    }),
                    "Coding edit applied",
                ))
            }
            "verify" => {
                ensure_only_keys(object, &["action", "phase", "task_id", "adoption_token"])?;
                let task_id = required_string(object, "task_id")?;
                let mut checkpoint = self.load_coding_checkpoint(
                    task_id,
                    action,
                    request_id,
                    owner_session,
                    object.get("adoption_token").and_then(Value::as_str),
                )?;
                if checkpoint.completed {
                    return Ok(coding_checkpoint_result(
                        &checkpoint,
                        "persisted",
                        "Coding task already persisted",
                    ));
                }
                if checkpoint.current_session_id.is_some() {
                    return Ok(coding_checkpoint_result(
                        &checkpoint,
                        "verifying",
                        "Verification session is already running; use resume",
                    ));
                }
                let entering_verify = checkpoint.current_step.as_deref() == Some("edit")
                    && checkpoint.next_step.as_deref() == Some("verify")
                    && checkpoint.patch_applied
                    && checkpoint.command_index == 0
                    && checkpoint.command_results.is_empty()
                    && checkpoint.failure.is_none();
                let retrying_verify = checkpoint.current_step.as_deref() == Some("verify")
                    && checkpoint.next_step.as_deref() == Some("verify")
                    && checkpoint.command_index <= checkpoint.verification_plan.len();
                if !entering_verify && !retrying_verify {
                    return Err(FacadeError::new(
                        FacadeErrorCode::SessionUnavailable,
                        "coding task phase order requires a completed edit before verify",
                        false,
                    ));
                }
                let original = workflow_object_args(&checkpoint.arguments)?;
                let project_path = original.get("path").and_then(Value::as_str).unwrap_or(".");
                let project = self.adapter.project_context(project_path)?;
                let selected_path = project
                    .get("selected_path")
                    .and_then(Value::as_str)
                    .ok_or_else(command_state_internal_error)?
                    .to_string();
                if entering_verify {
                    checkpoint.verification_plan = self
                        .adapter
                        .coding_verification_plan(&selected_path)?
                        .into_iter()
                        .collect();
                    checkpoint.commands = checkpoint.verification_plan.clone();
                }
                checkpoint.current_step = Some("verify".into());
                checkpoint.next_step = Some("persist".into());
                checkpoint.failure = None;
                persist_agent_checkpoint(&self.adapter, &checkpoint)?;

                for index in checkpoint.command_index..checkpoint.verification_plan.len() {
                    let step = checkpoint.verification_plan[index]
                        .as_object()
                        .ok_or_else(command_state_internal_error)?;
                    let command = required_workflow_string(step, "command")?;
                    let shell: ShellSelector = serde_json::from_value(
                        step.get("shell")
                            .cloned()
                            .unwrap_or_else(|| Value::String("cmd".into())),
                    )
                    .map_err(|_| invalid_argument())?;
                    checkpoint.command_inflight = true;
                    checkpoint.current_session_id = None;
                    persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                    let result = match self.adapter.execute_shell(
                        ShellCommandRequest {
                            execution: ShellExecutionSpec {
                                shell,
                                command: command.to_string(),
                                cwd: Path::new(&selected_path).to_path_buf(),
                                timeout_ms: 600_000,
                                max_output_bytes: 65_536,
                            },
                            yield_time_ms: 30_000,
                            stdin: None,
                            owner_task_id: Some(checkpoint.workflow_id.clone()),
                            owner_session: owner_session.cloned(),
                        },
                        request_id,
                    ) {
                        Ok(result) => result,
                        Err(error) => {
                            checkpoint.command_inflight = false;
                            checkpoint.current_session_id = None;
                            if error.code == FacadeErrorCode::ProcessCancelled {
                                checkpoint.current_step = Some("cancelled".into());
                                checkpoint.next_step = None;
                                checkpoint.completed = true;
                                checkpoint.failure =
                                    Some(WorkflowFailure::new("cancelled", None::<String>));
                            } else {
                                checkpoint.current_step = Some("verify".into());
                                checkpoint.next_step = Some("verify".into());
                                checkpoint.failure =
                                    Some(WorkflowFailure::new(error.code.as_str(), None::<String>));
                            }
                            persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                            return Err(error);
                        }
                    };
                    if result.get("isError").and_then(Value::as_bool) == Some(true) {
                        checkpoint.command_inflight = false;
                        checkpoint.failure =
                            Some(WorkflowFailure::at_step("verification_failed", index));
                        checkpoint.next_step = Some("verify".into());
                        persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                        return Ok(result);
                    }
                    let data = stable_data(&result);
                    if let Some(output_ref) = data.get("output_ref").and_then(Value::as_str) {
                        if !checkpoint
                            .output_refs
                            .iter()
                            .any(|value| value == output_ref)
                        {
                            checkpoint.output_refs.push(output_ref.to_string());
                        }
                    }
                    if data.get("status").and_then(Value::as_str) == Some("running") {
                        let session_id = data
                            .get("session_id")
                            .and_then(Value::as_str)
                            .ok_or_else(command_state_internal_error)?;
                        checkpoint.current_session_id = Some(session_id.to_string());
                        persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                        return Ok(coding_checkpoint_result(
                            &checkpoint,
                            "verifying",
                            "Verification command is running",
                        ));
                    }
                    checkpoint.command_inflight = false;
                    checkpoint.current_session_id = None;
                    checkpoint.command_index = index + 1;
                    checkpoint.command_results.push(data.clone());
                    let evidence = json!({
                        "kind":step.get("kind").and_then(Value::as_str).unwrap_or("project_gate"),
                        "command":command,
                        "status":data.get("status").cloned().unwrap_or_else(|| Value::String("completed".into())),
                        "exit_code":data.get("exit_code").cloned().unwrap_or(Value::Null),
                        "output_ref":data.get("output_ref").cloned().unwrap_or(Value::Null)
                    });
                    if command.contains("build") {
                        checkpoint.build_results.push(evidence);
                    } else {
                        checkpoint.test_results.push(evidence);
                    }
                    persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                }
                checkpoint.command_inflight = false;
                checkpoint.current_session_id = None;
                checkpoint.current_step = Some("verify".into());
                checkpoint.next_step = Some("persist".into());
                persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                Ok(coding_checkpoint_result(
                    &checkpoint,
                    "verifying",
                    "Verification plan completed",
                ))
            }
            "persist" => {
                ensure_only_keys(object, &["action", "phase", "task_id", "adoption_token"])?;
                let task_id = required_string(object, "task_id")?;
                let mut checkpoint = self.load_coding_checkpoint(
                    task_id,
                    action,
                    request_id,
                    owner_session,
                    object.get("adoption_token").and_then(Value::as_str),
                )?;
                if checkpoint.current_session_id.is_some()
                    || checkpoint.command_inflight
                    || checkpoint.current_step.as_deref() != Some("verify")
                    || checkpoint.next_step.as_deref() != Some("persist")
                    || checkpoint.failure.is_some()
                    || checkpoint.command_index != checkpoint.verification_plan.len()
                    || checkpoint.command_results.len() != checkpoint.verification_plan.len()
                    || checkpoint.command_results.iter().any(|result| {
                        result.get("status").and_then(Value::as_str) != Some("completed")
                    })
                {
                    return Err(FacadeError::new(
                        FacadeErrorCode::SessionUnavailable,
                        "coding task cannot persist until the full verification plan completes successfully",
                        true,
                    ));
                }
                if !checkpoint.completed {
                    let original = workflow_object_args(&checkpoint.arguments)?;
                    let project_path = original.get("path").and_then(Value::as_str).unwrap_or(".");
                    let project = self.adapter.project_context(project_path)?;
                    let selected_path = project
                        .get("selected_path")
                        .and_then(Value::as_str)
                        .ok_or_else(command_state_internal_error)?;
                    let git_after = self.adapter.git_workflow(
                        GitWorkflowAction::Status,
                        json!({"path":selected_path}),
                        request_id,
                    )?;
                    checkpoint.git_after = Some(stable_data(&git_after));
                    checkpoint.current_step = Some("persist".into());
                    checkpoint.next_step = None;
                    checkpoint.completed = true;
                    checkpoint.failure = None;
                    persist_agent_checkpoint(&self.adapter, &checkpoint)?;
                }
                Ok(coding_checkpoint_result(
                    &checkpoint,
                    "persisted",
                    "Coding task persisted",
                ))
            }
            _ => Err(invalid_argument()),
        }
    }

    pub(super) fn load_coding_checkpoint(
        &mut self,
        task_id: &str,
        action: &str,
        request_id: Option<&Value>,
        owner_session: Option<&McpSessionId>,
        adoption_token: Option<&str>,
    ) -> Result<WorkflowCheckpoint, FacadeError> {
        let stored = self.adapter.load_workflow_checkpoint()?.ok_or_else(|| {
            FacadeError::new(FacadeErrorCode::NotFound, "coding task 不存在", false)
        })?;
        let mut checkpoint: WorkflowCheckpoint =
            serde_json::from_value(stored).map_err(workflow_checkpoint_error)?;
        if !checkpoint.is_coding_task() || checkpoint.workflow_id != task_id {
            return Err(FacadeError::new(
                FacadeErrorCode::NotFound,
                "coding task 不存在",
                false,
            ));
        }
        if checkpoint.owner_session_id.as_deref() != owner_session.map(McpSessionId::as_str) {
            let Some(owner_session) = owner_session else {
                return Err(FacadeError::new(
                    FacadeErrorCode::TaskNotOwned,
                    "coding task 不属于当前 MCP Session",
                    false,
                ));
            };
            if !workflow_adoption_token_matches(&checkpoint, adoption_token) {
                return Err(FacadeError::new(
                    FacadeErrorCode::TaskNotOwned,
                    "coding task transfer requires its adoption_token",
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
        if original.get("action").and_then(Value::as_str) != Some(action) {
            return Err(invalid_argument());
        }
        ensure_coding_git_baseline(&mut self.adapter, &checkpoint, request_id)?;
        Ok(checkpoint)
    }
}
