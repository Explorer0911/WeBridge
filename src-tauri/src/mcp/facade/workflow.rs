use std::path::Path;

use serde_json::{Map, Value, json};

use crate::control_plane::workflow_checkpoint::WorkflowFailure;
use crate::domain::{McpSessionId, TaskId};
use crate::execution::shell::{ShellExecutionSpec, ShellSelector};
use crate::state::PermissionMode;
use crate::workspace::path_authority::workspace_relative_path_valid;

use super::adapter::WorkspaceRuntimeAdapter;
use super::errors::{FacadeError, FacadeErrorCode};
use super::helpers::{invalid_argument, stable_success};
use super::workspace_git_ops::{
    agent_action_allows_process, agent_action_allows_write, coding_checkpoint_result,
    ensure_checkpoint_slot_available, ensure_coding_git_baseline, ensure_only_keys,
    expected_files_from_checkpoint, hash_workflow_adoption_token, new_workflow_adoption_token,
    object_args, parse_directory_changes, persist_agent_checkpoint, public_patch_targets_valid,
    required_string, required_workflow_string, resolve_project_workdir, stable_data,
    terminalize_legacy_checkpoint_failure, workflow_adoption_token_matches, workflow_object_args,
    workflow_value,
};
use super::{
    AgentFacade, CommandControlAction, GitWorkflowAction, ShellCommandRequest, WorkflowCheckpoint,
    command_state_internal_error, workflow_checkpoint_error,
};

mod coding;
mod resume;

#[derive(Clone, Copy)]
struct WorkflowCallContext<'a> {
    request_id: Option<&'a Value>,
    task_id: &'a TaskId,
    owner_session: Option<&'a McpSessionId>,
}

impl<A: WorkspaceRuntimeAdapter> AgentFacade<A> {
    pub(super) fn agent_workflow(
        &mut self,
        mode: PermissionMode,
        arguments: Value,
        request_id: Option<&Value>,
        task_id: &TaskId,
        owner_session: Option<&McpSessionId>,
    ) -> Result<Value, FacadeError> {
        let object = object_args_ref(&arguments)?;
        let action = required_string(object, "action")?;
        let workflow_context = WorkflowCallContext {
            request_id,
            task_id,
            owner_session,
        };
        if !matches!(
            action,
            "diagnose"
                | "bugfix"
                | "feature"
                | "refactor"
                | "test_failure"
                | "build_release"
                | "document"
                | "resume"
                | "custom"
        ) {
            return Err(invalid_argument());
        }
        if action == "resume" {
            ensure_only_keys(object, &["action", "task_id", "adoption_token"])?;
            let durable_task_id = object
                .get("task_id")
                .map(|value| {
                    value
                        .as_str()
                        .filter(|value| !value.trim().is_empty())
                        .ok_or_else(invalid_argument)
                })
                .transpose()?;
            return self.resume_agent_workflow(
                mode,
                request_id,
                task_id,
                owner_session,
                durable_task_id,
                object.get("adoption_token").and_then(Value::as_str),
            );
        }
        if let Some(phase) = object.get("phase").and_then(Value::as_str) {
            return self.coding_agent_workflow_phase(
                mode,
                action,
                phase,
                object,
                &workflow_context,
            );
        }

        let dry_run_requested = object
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let has_directory_changes = object
            .get("directory_changes")
            .and_then(Value::as_array)
            .is_some_and(|values| !values.is_empty());
        let has_commands = object
            .get("commands")
            .and_then(Value::as_array)
            .is_some_and(|values| !values.is_empty());
        let patch = object.get("patch").and_then(Value::as_str);

        // schema41 stale-projection compatibility: an older downstream client that only knows
        // action/objective/path/patch/resume can still drive the same durable coding task.
        if agent_action_allows_write(action)
            && !dry_run_requested
            && patch.is_none()
            && !has_directory_changes
            && !has_commands
            && object
                .get("objective")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        {
            let mut prepared = object.clone();
            prepared.insert("phase".into(), Value::String("prepare".into()));
            return self.coding_agent_workflow_phase(
                mode,
                action,
                "prepare",
                &prepared,
                &workflow_context,
            );
        }

        if !dry_run_requested && !has_directory_changes && !has_commands {
            if let Some(patch) = patch {
                if let Some(stored) = self.adapter.load_workflow_checkpoint()? {
                    let checkpoint: WorkflowCheckpoint =
                        serde_json::from_value(stored).map_err(workflow_checkpoint_error)?;
                    if checkpoint.is_coding_task()
                        && !checkpoint.completed
                        && checkpoint.next_step.as_deref() == Some("edit")
                    {
                        let original = workflow_object_args(&checkpoint.arguments)?;
                        let original_action = required_string(&original, "action")?;
                        let same_objective = object
                            .get("objective")
                            .and_then(Value::as_str)
                            .map(|value| checkpoint.objective.as_deref() == Some(value))
                            .unwrap_or(true);
                        let requested_path =
                            object.get("path").and_then(Value::as_str).unwrap_or(".");
                        let original_path =
                            original.get("path").and_then(Value::as_str).unwrap_or(".");
                        if original_action != action
                            || !same_objective
                            || requested_path != original_path
                        {
                            return Err(FacadeError::new(
                                FacadeErrorCode::SessionUnavailable,
                                "存在未完成的 coding task；旧客户端请求与该 task 不匹配",
                                false,
                            ));
                        }
                        let mut edited = Map::new();
                        edited.insert("action".into(), Value::String(action.to_string()));
                        edited.insert("phase".into(), Value::String("edit".into()));
                        edited.insert(
                            "task_id".into(),
                            Value::String(checkpoint.workflow_id.clone()),
                        );
                        edited.insert("patch".into(), Value::String(patch.to_string()));
                        edited.insert(
                            "expected_files".into(),
                            Value::Object(expected_files_from_checkpoint(&checkpoint)),
                        );
                        return self.coding_agent_workflow_phase(
                            mode,
                            action,
                            "edit",
                            &edited,
                            &workflow_context,
                        );
                    }
                }
            }
        }
        let project_path = match object.get("path") {
            Some(value) => value.as_str().ok_or_else(invalid_argument)?,
            None => ".",
        };
        let mut project = self.adapter.project_context(project_path)?;
        let selected_path = project
            .get("selected_path")
            .and_then(Value::as_str)
            .ok_or_else(|| FacadeError::new(FacadeErrorCode::Internal, "项目上下文无效", false))?
            .to_string();
        let dry_run = object
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if dry_run {
            let mut actual = arguments.clone();
            if let Some(actual) = actual.as_object_mut() {
                actual.remove("dry_run");
            }
            let explanation = self.policy_explanation(mode, "agent_workflow", &actual);
            let command_explanations = object
                .get("commands")
                .and_then(Value::as_array)
                .map(|commands| {
                    commands
                        .iter()
                        .filter_map(|command| command.as_object())
                        .map(|command| {
                            let args = json!({
                                "command":command.get("command").and_then(Value::as_str).unwrap_or_default(),
                                "shell":command.get("shell").and_then(Value::as_str).unwrap_or("auto"),
                                "workdir":command.get("workdir").and_then(Value::as_str).unwrap_or(".")
                            });
                            self.policy_explanation(mode, "exec_command", &args)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let workspace = self.workspace_context(mode, json!({}), request_id)?;
            return Ok(stable_success(
                json!({
                    "action":action,
                    "objective":object.get("objective").and_then(Value::as_str),
                    "state":"completed",
                    "workspace":stable_data(&workspace),
                    "project":project,
                    "git_before":{},
                    "patch_applied":false,
                    "directory_changes":[],
                    "commands":command_explanations,
                    "explain":explanation
                }),
                "Agent workflow policy explained without execution",
            ));
        }
        let directory_changes = parse_directory_changes(object)?;
        let commands = object
            .get("commands")
            .map(|value| value.as_array().ok_or_else(invalid_argument))
            .transpose()?
            .cloned()
            .unwrap_or_default();
        if patch.is_some() && !agent_action_allows_write(action) {
            return Err(invalid_argument());
        }
        if !commands.is_empty() && !agent_action_allows_process(action) {
            return Err(invalid_argument());
        }
        let has_work = !directory_changes.is_empty() || patch.is_some() || !commands.is_empty();
        let directory_count = directory_changes.len();
        let command_count = commands.len();
        if has_work {
            ensure_checkpoint_slot_available(&self.adapter)?;
        }
        let mut checkpoint = has_work.then(|| {
            let mut checkpoint = WorkflowCheckpoint::new(task_id.to_string(), arguments.clone());
            checkpoint.owner_session_id = owner_session.map(ToString::to_string);
            checkpoint
        });
        if let Some(checkpoint) = checkpoint.as_ref() {
            persist_agent_checkpoint(&self.adapter, checkpoint)?;
        }
        macro_rules! legacy_checkpoint_try {
            ($expression:expr) => {
                match $expression {
                    Ok(value) => value,
                    Err(error) => {
                        terminalize_legacy_checkpoint_failure(
                            &self.adapter,
                            &mut checkpoint,
                            error.code.as_str(),
                        )?;
                        return Err(error);
                    }
                }
            };
        }
        let workspace = legacy_checkpoint_try!(self.adapter.workspace_context(request_id));
        let git_before = legacy_checkpoint_try!(self.adapter.git_workflow(
            GitWorkflowAction::Status,
            json!({"path":selected_path}),
            request_id,
        ));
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

        let mut directory_results = Vec::with_capacity(directory_changes.len());
        for (index, (directory_action, directory_path)) in directory_changes.iter().enumerate() {
            if let Some(checkpoint) = checkpoint.as_mut() {
                checkpoint.current_step =
                    Some(format!("directory {}/{}", index + 1, directory_count));
                checkpoint.next_step = Some(
                    if index + 1 < directory_count {
                        "directory"
                    } else if patch.is_some() {
                        "patch"
                    } else if command_count > 0 {
                        "command"
                    } else {
                        "complete"
                    }
                    .into(),
                );
                checkpoint.directory_inflight = true;
                persist_agent_checkpoint(&self.adapter, checkpoint)?;
            }
            let result = legacy_checkpoint_try!(
                self.adapter
                    .apply_directory_change(directory_action, directory_path)
            );
            directory_results.push(result.clone());
            if let Some(checkpoint) = checkpoint.as_mut() {
                checkpoint.directory_inflight = false;
                checkpoint.directory_index = index + 1;
                checkpoint.directory_results.push(result);
                persist_agent_checkpoint(&self.adapter, checkpoint)?;
            }
        }

        let mut applied_patch = false;
        if let Some(patch) = patch {
            if !public_patch_targets_valid(patch) {
                let error = FacadeError::new(
                    FacadeErrorCode::WorkspaceDenied,
                    "补丁目标不在当前工作区内",
                    false,
                );
                terminalize_legacy_checkpoint_failure(
                    &self.adapter,
                    &mut checkpoint,
                    error.code.as_str(),
                )?;
                return Err(error);
            }
            if let Some(checkpoint) = checkpoint.as_mut() {
                checkpoint.current_step = Some("patch".into());
                checkpoint.next_step = Some(
                    if command_count > 0 {
                        "command"
                    } else {
                        "complete"
                    }
                    .into(),
                );
                checkpoint.patch_inflight = true;
                persist_agent_checkpoint(&self.adapter, checkpoint)?;
            }
            legacy_checkpoint_try!(
                self.adapter
                    .apply_workflow_patch(json!({"patch":patch,"dry_run":false}), request_id)
            );
            applied_patch = true;
            if let Some(checkpoint) = checkpoint.as_mut() {
                checkpoint.patch_inflight = false;
                checkpoint.patch_applied = true;
                persist_agent_checkpoint(&self.adapter, checkpoint)?;
            }
        }

        let mut command_results = Vec::new();
        for (index, command) in commands.into_iter().enumerate() {
            let command = legacy_checkpoint_try!(command.as_object().ok_or_else(invalid_argument));
            let text = legacy_checkpoint_try!(required_string(command, "command"));
            let shell: ShellSelector = legacy_checkpoint_try!(
                serde_json::from_value(
                    command
                        .get("shell")
                        .cloned()
                        .unwrap_or_else(|| Value::String("auto".into())),
                )
                .map_err(|_| invalid_argument())
            );
            let workdir = command
                .get("workdir")
                .and_then(Value::as_str)
                .unwrap_or(".");
            if !workspace_relative_path_valid(workdir) {
                let error = FacadeError::new(
                    FacadeErrorCode::WorkspaceDenied,
                    "工作区路径参数无效",
                    false,
                );
                terminalize_legacy_checkpoint_failure(
                    &self.adapter,
                    &mut checkpoint,
                    error.code.as_str(),
                )?;
                return Err(error);
            }
            let effective_workdir = legacy_checkpoint_try!(resolve_project_workdir(
                &self.adapter,
                &selected_path,
                workdir,
            ));
            if let Some(checkpoint) = checkpoint.as_mut() {
                checkpoint.current_step = Some(format!("command {}/{}", index + 1, command_count));
                checkpoint.next_step = Some(
                    if index + 1 < command_count {
                        "command"
                    } else {
                        "complete"
                    }
                    .into(),
                );
                checkpoint.command_inflight = true;
                checkpoint.current_session_id = None;
                persist_agent_checkpoint(&self.adapter, checkpoint)?;
            }
            let result = legacy_checkpoint_try!(
                self.adapter.execute_shell(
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
                                .unwrap_or(65_536)
                                as usize,
                        },
                        yield_time_ms: command
                            .get("yield_time_ms")
                            .and_then(Value::as_u64)
                            .unwrap_or(10_000),
                        stdin: command
                            .get("stdin")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        owner_task_id: checkpoint
                            .as_ref()
                            .map(|checkpoint| checkpoint.workflow_id.clone()),
                        owner_session: owner_session.cloned(),
                    },
                    request_id,
                )
            );
            if result.get("isError").and_then(Value::as_bool) == Some(true) {
                let code = result
                    .pointer("/structuredContent/error/code")
                    .and_then(Value::as_str)
                    .unwrap_or("ProcessFailed");
                terminalize_legacy_checkpoint_failure(&self.adapter, &mut checkpoint, code)?;
                return Ok(result);
            }
            let data = stable_data(&result);
            let running = data.get("status").and_then(Value::as_str) == Some("running");
            command_results.push(data.clone());
            if running {
                let session_id = legacy_checkpoint_try!(
                    data.get("session_id")
                        .and_then(Value::as_str)
                        .ok_or_else(command_state_internal_error)
                );
                if let Some(checkpoint) = checkpoint.as_mut() {
                    checkpoint.current_session_id = Some(session_id.to_string());
                    persist_agent_checkpoint(&self.adapter, checkpoint)?;
                }
                return Ok(stable_success(
                    json!({
                        "action":action,
                        "workflow_id":checkpoint.as_ref().map(|checkpoint| checkpoint.workflow_id.as_str()),
                        "objective":object.get("objective").and_then(Value::as_str),
                        "state":"running",
                        "workspace":stable_data(&workspace),
                        "project":project,
                        "git_before":stable_data(&git_before),
                        "patch_applied":applied_patch,
                        "directory_changes":directory_results,
                        "commands":command_results
                    }),
                    "Agent workflow command is running",
                ));
            }
            if let Some(checkpoint) = checkpoint.as_mut() {
                checkpoint.command_inflight = false;
                checkpoint.current_session_id = None;
                checkpoint.command_index = index + 1;
                checkpoint.command_results.push(data);
                persist_agent_checkpoint(&self.adapter, checkpoint)?;
            }
        }

        let git_after = legacy_checkpoint_try!(self.adapter.git_workflow(
            GitWorkflowAction::Status,
            json!({"path":selected_path}),
            request_id,
        ));
        let state = if applied_patch || !directory_results.is_empty() || !command_results.is_empty()
        {
            "completed"
        } else {
            "context_ready"
        };
        if checkpoint.is_some() {
            self.adapter.clear_workflow_checkpoint()?;
        }
        let summary = if state == "context_ready" {
            "Agent workflow context ready"
        } else {
            "Agent workflow completed"
        };
        Ok(stable_success(
            json!({
                "action":action,
                "workflow_id":checkpoint.as_ref().map(|checkpoint| checkpoint.workflow_id.as_str()),
                "task_id":checkpoint.as_ref().map(|checkpoint| checkpoint.workflow_id.as_str()),
                "objective":object.get("objective").and_then(Value::as_str),
                "state":state,
                "summary":summary,
                "workspace":stable_data(&workspace),
                "project":project,
                "git_before":stable_data(&git_before),
                "git_after":stable_data(&git_after),
                "patch_applied":applied_patch,
                "directory_changes":directory_results,
                "commands":command_results
            }),
            summary,
        ))
    }
}

fn object_args_ref(value: &Value) -> Result<&Map<String, Value>, FacadeError> {
    object_args(value)
}
