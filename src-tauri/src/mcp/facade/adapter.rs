use std::io::Cursor;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{Map, Value, json};

use crate::control_plane::execution_registry::ExecutionRegistry;
use crate::control_plane::workflow_checkpoint::WorkflowCheckpointStore;
use crate::document::{DocumentRequest, DocumentResult, DocumentService};
use crate::domain::{ExecutionState, McpSessionId, PublicSessionId, TaskId, TerminalOutcome};
use crate::execution::shell::{ResolvedShellKind, ShellExecutionSpec, ShellExecutor, ShellSelector};
use crate::execution::toolbox::ToolboxResolver;
use crate::execution::verification::VerificationPlanner;
use crate::filesystem::edit::CodingEditService;
use crate::filesystem::service::{FilesystemCancellation, FilesystemError, FilesystemService};
use crate::state::RuntimeFault;
use crate::workspace::context::ContextService;
use crate::workspace::git_adapter::handle_git_tool_with_authority;
use crate::workspace::path_authority::{
    WorkspaceLifetimePin, WorkspaceResolver, workspace_relative_path_valid,
};

use super::errors::{FacadeError, FacadeErrorCode};
use super::helpers::{
    invalid_argument, normalize_coding_edit_error, normalize_document_error,
    normalize_filesystem_error, normalize_git_error, normalize_path_authority_error,
    normalize_private_error, normalize_runtime_error, normalize_shell_error, public_command_stderr,
    run_workspace_filesystem_with_authority, runtime_fault_name, session_unavailable,
    stable_command_error, stable_success,
};
use super::registry::{runtime_capability_mismatch, validate_runtime_capabilities};
use super::task_ops::{
    PublicCommandSessions, command_control_transport_timeout, command_public_status,
    command_result_prepend_output, command_summary, command_transport_timeout,
    normalize_execution_registry_error, primary_output_stream, public_local_output_page,
    public_stderr_page, validate_private_command_result_semantics,
    validate_private_read_output_semantics,
};
use super::workspace_git_ops::{
    compact_project_discovery, ensure_only_keys, normalize_git_success, object_args, optional_bool,
    ordinary_workspace_paths_match, required_string, stable_data, typed_expected_files,
};
use super::{
    AGENT_API_REVISION, AGENT_API_VERSION, CommandControlAction, GitWorkflowAction,
    ShellCommandRequest, WorkflowCheckpoint, command_state_internal_error, workflow_checkpoint_error,
};
use super::super::runtime::{CodingToolsRuntime, CodingToolsRuntimeError};

mod runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodingRuntimeHealthState {
    Ready,
    Recovering,
    Fault,
}

impl CodingRuntimeHealthState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Recovering => "recovering",
            Self::Fault => "fault",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodingRuntimeHealth {
    pub state: CodingRuntimeHealthState,
    pub root_process_alive: bool,
    pub authenticated_mcp: bool,
    pub fault: Option<RuntimeFault>,
}

pub trait WorkspaceRuntimeAdapter {
    fn negotiate(&mut self) -> Result<(), FacadeError>;
    fn workspace_context(&mut self, request_id: Option<&Value>) -> Result<Value, FacadeError>;
    fn validate_workspace_identity(&self) -> Result<(), FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "工作区身份验证不可用",
            false,
        ))
    }
    fn runtime_discovery(&self) -> Value {
        json!({
            "shells": {
                "cmd":{"available":false},
                "powershell_core":{"available":false},
                "windows_powershell":{"available":false},
                "auto_resolved":null
            },
            "git":{"available":false},
            "bundled_python":{"available":false},
            "bundled_node":{"available":false,"reason":"not_bundled"}
        })
    }
    fn live_runtime_health(&mut self) -> Result<CodingRuntimeHealth, FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "运行时健康状态不可用",
            true,
        ))
    }
    fn take_runtime_fault(&mut self) -> Option<RuntimeFault> {
        None
    }
    fn coding_context(&self, _project_path: &str, _objective: &str) -> Result<Value, FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "编码上下文不可用",
            false,
        ))
    }
    fn coding_verification_plan(&self, _project_path: &str) -> Result<Vec<Value>, FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "验证计划不可用",
            false,
        ))
    }
    fn verify_coding_edit_preconditions(
        &self,
        _expected: &Map<String, Value>,
    ) -> Result<(), FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "编辑前置条件验证不可用",
            false,
        ))
    }
    fn apply_coding_patch(
        &self,
        _patch: &str,
        _expected: &Map<String, Value>,
    ) -> Result<Vec<String>, FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "补丁应用能力不可用",
            false,
        ))
    }
    fn normalize_workspace_path(
        &self,
        path: &str,
        allow_missing_leaf: bool,
    ) -> Result<String, FacadeError>;
    fn project_context(&self, path: &str) -> Result<Value, FacadeError>;
    fn filesystem(&mut self, _arguments: Value) -> Result<Value, FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "文件系统服务不可用",
            false,
        ))
    }
    fn apply_directory_change(&mut self, action: &str, path: &str) -> Result<Value, FacadeError>;
    fn execute_shell(
        &mut self,
        request: ShellCommandRequest,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError>;
    fn control_command(
        &mut self,
        action: CommandControlAction,
        arguments: Value,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError>;
    fn authorize_command_resource(
        &self,
        _action: CommandControlAction,
        _arguments: &Map<String, Value>,
        _owner: &McpSessionId,
    ) -> Result<(), FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::TaskNotOwned,
            "command resource is not owned by the current MCP session",
            false,
        ))
    }
    fn transfer_workflow_executions(
        &self,
        _task_id: &TaskId,
        _owner: &McpSessionId,
    ) -> Result<(), FacadeError> {
        Ok(())
    }
    fn git_workflow(
        &mut self,
        action: GitWorkflowAction,
        arguments: Value,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError>;
    fn execute_document(&self, request: DocumentRequest) -> Result<DocumentResult, FacadeError> {
        let _ = request;
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "文档服务不可用",
            false,
        ))
    }
    fn apply_workflow_patch(
        &mut self,
        arguments: Value,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError>;
    fn inspect_image(
        &mut self,
        arguments: Value,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError>;
    fn root_is_running(&self) -> Result<Option<bool>, CodingToolsRuntimeError>;
    fn reap_command_sessions(&mut self) -> Result<(), FacadeError>;
    fn has_running_execution(&self) -> bool;
    fn load_workflow_checkpoint(&self) -> Result<Option<Value>, FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "工作流检查点不可用",
            false,
        ))
    }
    fn save_workflow_checkpoint(&self, _checkpoint: &Value) -> Result<(), FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "工作流检查点不可用",
            false,
        ))
    }
    fn clear_workflow_checkpoint(&self) -> Result<(), FacadeError> {
        Err(FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "工作流检查点不可用",
            false,
        ))
    }
    fn durable_command_terminal(&self, _session_id: &str) -> Option<Value> {
        None
    }
}

#[derive(Debug)]
pub struct CodingToolsRuntimeAdapter {
    runtime: CodingToolsRuntime,
    pub(super) workspace: PathBuf,
    pub(super) workspace_authority: WorkspaceResolver,
    workspace_lifetime_pin: WorkspaceLifetimePin,
    shell_executor: ShellExecutor,
    toolbox: ToolboxResolver,
    pub(super) public_commands: PublicCommandSessions,
    executions: ExecutionRegistry,
    workflow_checkpoint: WorkflowCheckpointStore,
    pub(super) cached_default_cwd: Option<String>,
    pub(super) cached_project_discovery: Option<Value>,
    pending_runtime_fault: Option<RuntimeFault>,
}

impl CodingToolsRuntimeAdapter {
    pub(super) fn new_with_executions(
        runtime: CodingToolsRuntime,
        executions: ExecutionRegistry,
    ) -> Result<Self, FacadeError> {
        let workspace = runtime.workspace().to_path_buf();
        let workspace_authority = runtime.workspace_authority();
        workspace_authority
            .input_path(".")
            .map_err(normalize_path_authority_error)?;
        let workspace_lifetime_pin = WorkspaceResolver::pin_active_workspace_lifetime(&workspace)
            .map_err(normalize_path_authority_error)?;
        workspace_authority
            .input_path(".")
            .map_err(normalize_path_authority_error)?;
        let toolbox = ToolboxResolver::probe(runtime.install_root());
        let workflow_checkpoint = WorkflowCheckpointStore::for_workspace(&workspace)
            .map_err(workflow_checkpoint_error)?;
        Ok(Self {
            runtime,
            workspace,
            workspace_authority,
            workspace_lifetime_pin,
            shell_executor: ShellExecutor::default(),
            toolbox,
            public_commands: PublicCommandSessions::default(),
            executions,
            workflow_checkpoint,
            cached_default_cwd: None,
            cached_project_discovery: None,
            pending_runtime_fault: None,
        })
    }

    pub fn into_runtime(self) -> CodingToolsRuntime {
        self.runtime
    }

    fn stable_workspace_relative_path(&self, absolute: &Path) -> Result<String, FacadeError> {
        self.workspace_authority
            .display_path(absolute)
            .map_err(normalize_path_authority_error)
    }

    fn private_call(
        &mut self,
        name: &str,
        arguments: Value,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        let raw = match self
            .runtime
            .call_tool_with_request_id(name, arguments, request_id)
        {
            Ok(raw) => raw,
            Err(error) => {
                if !matches!(error, CodingToolsRuntimeError::RequestTimeout) {
                    self.pending_runtime_fault = Some(error.runtime_fault());
                }
                return Err(normalize_runtime_error(error));
            }
        };
        if raw.get("isError").and_then(Value::as_bool) == Some(true)
            || raw
                .get("structuredContent")
                .and_then(|value| value.get("ok"))
                .and_then(Value::as_bool)
                == Some(false)
        {
            return Err(normalize_private_error(&raw));
        }
        Ok(raw)
    }

    fn private_call_with_timeout(
        &mut self,
        name: &str,
        arguments: Value,
        request_id: Option<&Value>,
        transport_timeout: std::time::Duration,
    ) -> Result<Value, FacadeError> {
        let raw = match self.runtime.call_tool_with_request_id_and_timeout(
            name,
            arguments,
            request_id,
            transport_timeout,
        ) {
            Ok(raw) => raw,
            Err(error) => {
                if !matches!(error, CodingToolsRuntimeError::RequestTimeout) {
                    self.pending_runtime_fault = Some(error.runtime_fault());
                }
                return Err(normalize_runtime_error(error));
            }
        };
        if raw.get("isError").and_then(Value::as_bool) == Some(true)
            || raw
                .get("structuredContent")
                .and_then(|value| value.get("ok"))
                .and_then(Value::as_bool)
                == Some(false)
        {
            return Err(normalize_private_error(&raw));
        }
        Ok(raw)
    }

    fn resolve_existing_workspace_path(&self, relative: &str) -> Result<PathBuf, FacadeError> {
        self.workspace_authority
            .resolve_workspace_path(Some(relative), ".", false)
            .map_err(normalize_path_authority_error)
    }

    fn normalized_workspace_path(
        &self,
        raw: &str,
        allow_missing_leaf: bool,
    ) -> Result<String, FacadeError> {
        let resolved = self
            .workspace_authority
            .resolve_workspace_path(Some(raw), ".", allow_missing_leaf)
            .map_err(normalize_path_authority_error)?;
        self.workspace_authority
            .display_path(&resolved)
            .map_err(normalize_path_authority_error)
    }

    #[allow(dead_code)]
    fn probe_private_result_semantics(&mut self) -> Result<(), FacadeError> {
        let invocation = self
            .shell_executor
            .runtime_invocation(&ShellExecutionSpec {
                shell: ShellSelector::Auto,
                command: "$line=[Console]::In.ReadLine(); Write-Output ('LB_SEMANTIC_PROBE:'+ $line); Start-Sleep -Seconds 30".into(),
                cwd: PathBuf::from("."),
                timeout_ms: 45_000,
                max_output_bytes: 65_536,
            })
            .map_err(|error| normalize_shell_error(error, ShellSelector::Auto))?;
        let exec = self.private_call(
            "exec_command",
            json!({
                "cmd":invocation.command_line,
                "workdir":".",
                "timeout_ms":45_000,
                "yield_time_ms":0,
                "max_output_bytes":65_536,
                "verbosity":"full",
                "env":{"COMSPEC":invocation.comspec.to_string_lossy()}
            }),
            None,
        )?;
        let (session_id, stdout_ref) = validate_private_command_result_semantics(&exec, true)?;
        let result = (|| {
            let written = self.private_call(
                "write_stdin",
                json!({
                    "session_id":session_id,
                    "chars":"probe\n",
                    "yield_time_ms":1_000,
                    "max_output_bytes":65_536,
                    "verbosity":"full"
                }),
                None,
            )?;
            validate_private_command_result_semantics(&written, true)?;
            let retained = self.private_call(
                "read_output",
                json!({"output_ref":stdout_ref,"stream":"stdout","offset":0,"limit":4096}),
                None,
            )?;
            validate_private_read_output_semantics(&retained)?;
            let killed = self.private_call_with_timeout(
                "kill_session",
                json!({
                    "session_id":session_id,
                    "signal":"TERM",
                    "wait_ms":1_000,
                    "max_output_bytes":65_536,
                    "verbosity":"full"
                }),
                None,
                std::time::Duration::from_secs(4),
            )?;
            validate_private_command_result_semantics(&killed, false)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = self.private_call_with_timeout(
                "kill_session",
                json!({"session_id":session_id,"signal":"KILL","wait_ms":1_000,"max_output_bytes":4096}),
                None,
                std::time::Duration::from_secs(4),
            );
        }
        result
    }
}

impl CodingToolsRuntimeAdapter {
    fn normalize_command_result(
        &mut self,
        raw: &Value,
        public_session_id: &str,
        action: Option<CommandControlAction>,
    ) -> Result<Value, FacadeError> {
        let structured = raw.get("structuredContent").and_then(Value::as_object);
        let private_status = structured
            .and_then(|object| object.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("exited");
        let exit_code = structured
            .and_then(|object| object.get("exit_code"))
            .and_then(Value::as_i64);
        let timed_out = structured
            .and_then(|object| object.get("timed_out"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let observed_status = command_public_status(private_status, exit_code, timed_out);
        let cancellation_signal = self
            .executions
            .cancellation_signal(&PublicSessionId::new(public_session_id));
        let public_status = if cancellation_signal.is_some()
            && matches!(observed_status, "completed" | "failed" | "cancelled")
        {
            "cancelled"
        } else {
            observed_status
        };

        let mut data = Map::new();
        data.insert("status".into(), Value::String(public_status.into()));
        if let Some(exit_code) = exit_code {
            data.insert("exit_code".into(), Value::from(exit_code));
        }
        if let Some(signal) = structured
            .and_then(|object| object.get("signal"))
            .and_then(Value::as_str)
        {
            data.insert("signal".into(), Value::String(signal.to_string()));
        } else if let Some(signal) = cancellation_signal {
            data.insert("signal".into(), Value::String(signal));
        }
        data.insert(
            "session_id".into(),
            Value::String(public_session_id.to_string()),
        );
        if let Some((task_id, execution_id, elapsed_ms)) = self
            .public_commands
            .stable_metadata(&self.executions, public_session_id)
        {
            data.insert("task_id".into(), Value::String(task_id));
            data.insert("execution_id".into(), Value::String(execution_id));
            data.insert("elapsed_ms".into(), Value::from(elapsed_ms));
        }
        if let Some(value) = structured.and_then(|object| object.get("truncated")) {
            if value.is_boolean() {
                data.insert("truncated".into(), value.clone());
            }
        }
        let output = self.safe_command_output_for_session(raw, public_session_id);
        data.insert("output".into(), Value::String(output));
        self.map_private_output_refs(structured, &mut data, public_session_id);

        let result = match public_status {
            "running" => stable_success(Value::Object(data), command_summary("running")),
            "completed" => stable_success(Value::Object(data), command_summary("completed")),
            "failed" => stable_command_error(
                FacadeErrorCode::ProcessFailed,
                command_summary("failed"),
                data,
            ),
            "timed_out" => stable_command_error(
                FacadeErrorCode::ProcessTimedOut,
                command_summary("timed_out"),
                data,
            ),
            "cancelled" => stable_success(Value::Object(data), command_summary("cancelled")),
            _ => stable_command_error(
                FacadeErrorCode::SessionUnavailable,
                command_summary("lost"),
                data,
            ),
        };
        if public_status != "running" {
            self.public_commands.mark_terminal(
                public_session_id,
                result.clone(),
                &self.executions,
            )?;
        }
        if action == Some(CommandControlAction::Kill) && public_status == "cancelled" {
            self.mark_owner_workflow_waiting_after_kill(public_session_id)?;
        }
        Ok(result)
    }

    fn mark_owner_workflow_waiting_after_kill(&self, session_id: &str) -> Result<(), FacadeError> {
        self.workflow_checkpoint
            .settle_command_kill::<Value>(session_id)
            .map(|_| ())
            .map_err(workflow_checkpoint_error)
    }

    fn safe_command_output_for_session(&mut self, raw: &Value, public_session_id: &str) -> String {
        let Some(structured) = raw.get("structuredContent").and_then(Value::as_object) else {
            return String::new();
        };
        let stdout = structured
            .get("stdout")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let stderr = structured
            .get("stderr")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let stderr = self
            .public_commands
            .filter_private_stderr(public_session_id, stderr);
        [stdout, stderr.as_str()]
            .into_iter()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(if stdout.is_empty() || stderr.is_empty() {
                ""
            } else {
                "\n"
            })
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn normalize_read_output(raw: &Value, public_output_ref: &str) -> Value {
        let structured = raw.get("structuredContent").and_then(Value::as_object);
        let mut data = Map::new();
        data.insert(
            "output_ref".into(),
            Value::String(public_output_ref.to_string()),
        );
        for key in [
            "stream",
            "offset",
            "requested_offset",
            "limit",
            "next_offset",
            "truncated",
        ] {
            if let Some(value) = structured.and_then(|object| object.get(key)) {
                data.insert(key.into(), value.clone());
            }
        }
        if let Some(content) = structured
            .and_then(|object| object.get("content"))
            .and_then(Value::as_str)
        {
            let stream = structured
                .and_then(|object| object.get("stream"))
                .and_then(Value::as_str)
                .unwrap_or("stdout");
            let content = if stream == "stderr" {
                public_command_stderr(content)
            } else {
                content.to_string()
            };
            let returned_bytes = content.len() as u64;
            data.insert("returned_bytes".into(), Value::from(returned_bytes));
            data.insert("content".into(), Value::String(content));
            if let Some(total_bytes) = structured
                .and_then(|object| {
                    object
                        .get("total_stream_bytes")
                        .or_else(|| object.get("total_bytes"))
                })
                .and_then(Value::as_u64)
            {
                data.insert("total_bytes".into(), Value::from(total_bytes));
            }
        } else {
            data.insert("returned_bytes".into(), Value::from(0u64));
            if let Some(total_bytes) = structured
                .and_then(|object| {
                    object
                        .get("total_stream_bytes")
                        .or_else(|| object.get("total_bytes"))
                })
                .and_then(Value::as_u64)
            {
                data.insert("total_bytes".into(), Value::from(total_bytes));
            }
        }
        stable_success(Value::Object(data), "Command output read")
    }

    fn map_private_output_refs(
        &mut self,
        structured: Option<&Map<String, Value>>,
        data: &mut Map<String, Value>,
        public_session_id: &str,
    ) {
        let Some(structured) = structured else {
            return;
        };
        if let Some(private) = structured.get("output_ref").and_then(Value::as_str) {
            let stream = primary_output_stream(structured, private);
            data.insert(
                "output_ref".into(),
                Value::String(self.public_commands.public_output_for_private(
                    private,
                    public_session_id,
                    stream,
                )),
            );
        }
        if let Some(private_refs) = structured.get("output_refs").and_then(Value::as_object) {
            let mut public_refs = Map::new();
            for stream in ["stdout", "stderr"] {
                if let Some(private) = private_refs.get(stream).and_then(Value::as_str) {
                    public_refs.insert(
                        stream.into(),
                        Value::String(self.public_commands.public_output_for_private(
                            private,
                            public_session_id,
                            stream,
                        )),
                    );
                }
            }
            if !public_refs.is_empty() {
                data.insert("output_refs".into(), Value::Object(public_refs));
            }
        }
    }
}

pub(crate) fn validate_workspace_context_probe(
    raw: &Value,
    expected_workspace: &Path,
) -> Result<(), FacadeError> {
    let structured = raw
        .get("structuredContent")
        .and_then(Value::as_object)
        .ok_or_else(runtime_capability_mismatch)?;
    let workspace = structured
        .get("workspace")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(runtime_capability_mismatch)?;
    let default_cwd = structured
        .get("default_cwd")
        .and_then(Value::as_str)
        .ok_or_else(runtime_capability_mismatch)?;
    if !expected_workspace.is_absolute()
        || expected_workspace.to_string_lossy().starts_with(r"\\?\")
        || expected_workspace.to_string_lossy().starts_with("//?/")
        || !Path::new(workspace).is_absolute()
        || workspace.starts_with(r"\\?\")
        || workspace.starts_with("//?/")
        || !ordinary_workspace_paths_match(expected_workspace, workspace)
        || !workspace_relative_path_valid(default_cwd)
    {
        return Err(runtime_capability_mismatch());
    }
    Ok(())
}
