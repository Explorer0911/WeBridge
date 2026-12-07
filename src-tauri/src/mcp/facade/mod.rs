#[allow(unused_imports)]
use std::io::Cursor;
#[allow(unused_imports)]
use std::path::{Path, PathBuf};

#[allow(unused_imports)]
use base64::Engine as _;
#[allow(unused_imports)]
use base64::engine::general_purpose::STANDARD;
#[allow(unused_imports)]
use serde_json::{Map, Value, json};

use crate::control_plane::execution_registry::ExecutionRegistry;
#[allow(unused_imports)]
use crate::control_plane::workflow_checkpoint::{
    WorkflowCheckpoint as StoredWorkflowCheckpoint, WorkflowCheckpointStore, WorkflowFailure,
};
#[allow(unused_imports)]
use crate::diagnostics::error::{
    DiagnosticErrorCode, DiagnosticPhase, ErrorDiagnostic, from_canonical_code,
    transport_unavailable,
};
#[allow(unused_imports)]
use crate::document::{DocumentError, DocumentRequest, DocumentResult, DocumentService};
#[allow(unused_imports)]
use crate::domain::{ExecutionState, McpSessionId, PublicSessionId, TaskId, TerminalOutcome};
#[allow(unused_imports)]
use crate::execution::policy::{CapabilityPolicy, DenyReason, PolicyDecision, command_task_kind};
#[allow(unused_imports)]
use crate::execution::shell::{
    ResolvedShellKind, ShellExecutionSpec, ShellExecutor, ShellResolveError, ShellSelector,
};
#[allow(unused_imports)]
use crate::execution::toolbox::ToolboxResolver;
#[allow(unused_imports)]
use crate::execution::verification::VerificationPlanner;
#[allow(unused_imports)]
use crate::filesystem::edit::{CodingEditError, CodingEditService};
#[allow(unused_imports)]
use crate::filesystem::service::{
    FilesystemCancellation, FilesystemContentSearchOptions, FilesystemError,
    FilesystemSearchOptions, FilesystemService,
};
#[allow(unused_imports)]
use crate::state::{
    Capability, CurrentTaskStatus, PermissionMode, RuntimeFault, SafeTaskSummary,
    TaskExecutionState, TaskKind,
};
#[allow(unused_imports)]
use crate::workspace::context::ContextService;
#[allow(unused_imports)]
use crate::workspace::git_adapter::handle_git_tool_with_authority;
#[allow(unused_imports)]
use crate::workspace::path_authority::{
    PathAuthorityError, WorkspaceLifetimePin, WorkspaceResolver, workspace_relative_path_valid,
};

use super::observation::WorkspaceObservationSeed;
use super::public_contract::ExecCommandArguments;
use super::runtime::{CodingToolsRuntime, CodingToolsRuntimeError};

type WorkflowCheckpoint = StoredWorkflowCheckpoint<Value>;

mod adapter;
mod errors;
mod helpers;
mod registry;
mod task_ops;
mod workflow;
mod workspace_git_ops;

pub use adapter::{
    CodingRuntimeHealth, CodingRuntimeHealthState, CodingToolsRuntimeAdapter,
    WorkspaceRuntimeAdapter,
};
pub(crate) use adapter::validate_workspace_context_probe;
pub use errors::{FacadeCallError, FacadeDenied, FacadeError, FacadeErrorCode};
pub use registry::validate_runtime_capabilities;
pub use super::public_contract::{
    AGENT_API_REVISION, AGENT_API_VERSION, ToolRegistry, V1_CORE_TOOL_NAMES,
};
pub(crate) use super::public_contract::{public_error_output_schema, stable_public_tool_catalog};

#[allow(unused_imports)]
pub(crate) use helpers::{
    FilesystemAction, FilesystemRequest, normalize_path_authority_error, parse_filesystem_request,
    public_command_stderr, public_safe_summary, public_task_kind,
    run_workspace_filesystem_with_authority, stable_command_error, stable_success,
};
#[allow(unused_imports)]
use helpers::{
    PublicFieldKind, invalid_argument, normalize_coding_edit_error, normalize_document_error,
    normalize_filesystem_error, normalize_git_error, normalize_private_error,
    normalize_runtime_error, normalize_shell_error, runtime_fault_name, sanitize_object_array,
    sanitize_public_fields, session_unavailable,
};
use registry::runtime_capability_mismatch;
#[allow(unused_imports)]
use task_ops::{
    PublicCommandSessions, command_control_transport_timeout, command_public_status,
    command_result_prepend_output, command_summary, command_transport_timeout,
    extract_clixml_error_strings, looks_like_clixml_protocol, next_public_handle,
    normalize_execution_registry_error, primary_output_stream, public_local_output_page,
    public_stderr_page, strip_private_powershell_prologue,
    validate_private_command_result_semantics, validate_private_read_output_semantics,
};
#[allow(unused_imports)]
use workspace_git_ops::{
    document_edits, document_source_format, document_success_summary, ensure_only_keys,
    normalize_git_success, object_args, optional_bool, optional_choice, optional_u32, optional_u64,
    optional_usize, ordinary_workspace_paths_match, public_patch_targets_valid,
    public_workspace_paths_valid, required_document_content, required_string,
    resolve_project_workdir, stable_data, valid_sha256,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandControlAction {
    Poll,
    Read,
    Write,
    Kill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitWorkflowAction {
    Status,
    Diff,
    Log,
    Show,
    Blame,
}

#[derive(Debug, Clone)]
pub struct ShellCommandRequest {
    pub execution: ShellExecutionSpec,
    pub yield_time_ms: u64,
    pub stdin: Option<String>,
    pub owner_task_id: Option<String>,
    pub owner_session: Option<McpSessionId>,
}

fn workflow_checkpoint_error<E: std::fmt::Display>(_error: E) -> FacadeError {
    FacadeError::new(FacadeErrorCode::Internal, "工作流恢复状态不可用", false)
}

fn command_state_internal_error() -> FacadeError {
    FacadeError::new(
        FacadeErrorCode::RuntimeUnavailable,
        "命令任务状态持久化失败",
        false,
    )
}

pub struct AgentFacade<A = CodingToolsRuntimeAdapter> {
    adapter: A,
    policy: CapabilityPolicy,
    registry: ToolRegistry,
}

pub(crate) struct TaskCallIdentity<'a> {
    pub request_id: Option<&'a Value>,
    pub task_id: TaskId,
    pub owner_session: Option<McpSessionId>,
}

impl AgentFacade<CodingToolsRuntimeAdapter> {
    pub(crate) fn from_coding_runtime_with_executions(
        runtime: CodingToolsRuntime,
        policy: CapabilityPolicy,
        executions: ExecutionRegistry,
    ) -> Result<Self, FacadeError> {
        let adapter = CodingToolsRuntimeAdapter::new_with_executions(runtime, executions)?;
        Self::with_adapter(adapter, policy)
    }

    pub(crate) fn workspace_authority(&self) -> WorkspaceResolver {
        self.adapter.workspace_authority.clone()
    }

    pub(crate) fn validate_workspace_identity(&self) -> Result<(), FacadeError> {
        self.adapter.validate_workspace_identity()
    }

    pub(crate) fn workspace_observation_seed(
        &self,
    ) -> Result<WorkspaceObservationSeed, FacadeError> {
        Ok(WorkspaceObservationSeed {
            workspace: self.adapter.workspace.to_string_lossy().into_owned(),
            default_cwd: self
                .adapter
                .cached_default_cwd
                .clone()
                .ok_or_else(runtime_capability_mismatch)?,
            project_discovery: self
                .adapter
                .cached_project_discovery
                .clone()
                .ok_or_else(runtime_capability_mismatch)?,
            runtime_discovery: self.adapter.runtime_discovery(),
        })
    }

    pub(crate) fn retain_local_output(
        &mut self,
        owner_session: McpSessionId,
        stream: &str,
        content: String,
    ) -> String {
        self.adapter
            .public_commands
            .retain_local_output(owner_session, stream, content)
    }

    pub fn into_runtime(self) -> CodingToolsRuntime {
        self.adapter.into_runtime()
    }
}

impl<A: WorkspaceRuntimeAdapter> AgentFacade<A> {
    pub fn with_adapter(mut adapter: A, policy: CapabilityPolicy) -> Result<Self, FacadeError> {
        adapter.negotiate()?;
        Ok(Self {
            adapter,
            policy,
            registry: ToolRegistry,
        })
    }

    pub fn public_tools(&self) -> Value {
        stable_public_tool_catalog()
    }

    pub fn replace_policy(&mut self, policy: CapabilityPolicy) {
        self.policy = policy;
    }

    pub fn privileged_tool_visible(&self, mode: PermissionMode, name: &str) -> bool {
        self.policy.privileged_tool_visible(mode, name)
    }

    pub fn elevated_decision(&self, mode: PermissionMode, arguments: &Value) -> PolicyDecision {
        self.policy
            .decide_request(mode, "elevated_exec", &[], arguments)
    }

    pub fn runtime_root_is_running(&self) -> Result<Option<bool>, CodingToolsRuntimeError> {
        self.adapter.root_is_running()
    }

    pub fn live_runtime_health(&mut self) -> Result<CodingRuntimeHealth, FacadeError> {
        self.adapter.live_runtime_health()
    }

    pub fn take_runtime_fault(&mut self) -> Option<RuntimeFault> {
        self.adapter.take_runtime_fault()
    }

    #[cfg(test)]
    pub(crate) fn durable_coding_task_snapshot(&self) -> Option<Value> {
        let stored = self.adapter.load_workflow_checkpoint().ok().flatten()?;
        let checkpoint: WorkflowCheckpoint = serde_json::from_value(stored).ok()?;
        if !checkpoint.is_coding_task() {
            return None;
        }
        let settled = checkpoint.completed
            || (checkpoint.current_session_id.is_none() && checkpoint.next_step.is_none());
        let state = if settled {
            match checkpoint.current_step.as_deref() {
                Some("cancelled") => "cancelled",
                Some("failed") => "failed",
                _ => "completed",
            }
        } else if checkpoint.current_session_id.is_some() {
            "active"
        } else {
            "waiting"
        };
        Some(json!({
            "state":state,
            "kind":"coding_workflow",
            "task_id":checkpoint.workflow_id,
            "current_step":checkpoint.current_step,
            "next_step":checkpoint.next_step,
            "completed":settled,
            "output_refs":checkpoint.output_refs
        }))
    }

    fn durable_workflow_current_snapshot(&self) -> Option<Value> {
        let stored = self.adapter.load_workflow_checkpoint().ok().flatten()?;
        let checkpoint: WorkflowCheckpoint = serde_json::from_value(stored).ok()?;
        if checkpoint.completed {
            return None;
        }
        let state = if checkpoint.current_session_id.is_some()
            || checkpoint.command_inflight
            || checkpoint.patch_inflight
            || checkpoint.directory_inflight
        {
            "running"
        } else {
            "waiting"
        };
        Some(json!({
            "state":state, "task_id":checkpoint.workflow_id, "kind":if checkpoint.is_coding_task(){"coding_workflow"}else{"workflow"},
            "current_step":checkpoint.current_step, "next_step":checkpoint.next_step,
            "progress_current":if checkpoint.current_step.as_deref()==Some("verify"){Some(checkpoint.command_index)}else{None},
            "progress_total":if checkpoint.current_step.as_deref()==Some("verify"){Some(checkpoint.verification_plan.len())}else{None}
        }))
    }

    pub(crate) fn task_aggregate_snapshot(&self) -> Value {
        let current_workflow = self.durable_workflow_current_snapshot();
        let state = if current_workflow.is_some() {
            "waiting"
        } else {
            "idle"
        };
        let mut aggregate = json!({"state":state,"current_workflow":current_workflow});
        if let (Some(object), Some(workflow)) = (
            aggregate.as_object_mut(),
            current_workflow.as_ref().and_then(Value::as_object),
        ) {
            for key in ["task_id", "kind", "current_step", "next_step"] {
                if let Some(value) = workflow.get(key) {
                    object.insert(key.into(), value.clone());
                }
            }
        }
        aggregate
    }

    pub fn reap_command_sessions(&mut self) -> Result<(), FacadeError> {
        self.adapter.reap_command_sessions()?;
        self.reconcile_terminal_workflow_command()
    }

    fn reconcile_terminal_workflow_command(&mut self) -> Result<(), FacadeError> {
        let Some(stored) = self.adapter.load_workflow_checkpoint()? else {
            return Ok(());
        };
        let mut checkpoint: WorkflowCheckpoint =
            serde_json::from_value(stored).map_err(workflow_checkpoint_error)?;
        if checkpoint.completed {
            return Ok(());
        }
        let Some(session_id) = checkpoint.current_session_id.clone() else {
            return Ok(());
        };
        let Some(terminal) = self.adapter.durable_command_terminal(&session_id) else {
            return Ok(());
        };
        let data = stable_data(&terminal);
        let Some(status) = data.get("status").and_then(Value::as_str) else {
            return Ok(());
        };
        if status == "running" {
            return Ok(());
        }

        checkpoint.command_inflight = false;
        checkpoint.current_session_id = None;
        match status {
            "completed" => {
                checkpoint.command_index = checkpoint.command_index.saturating_add(1);
                checkpoint.command_results.push(data);
                checkpoint.failure = None;
                if checkpoint.is_coding_task() {
                    checkpoint.current_step = Some("verify".into());
                    checkpoint.next_step = Some(
                        if checkpoint.command_index < checkpoint.verification_plan.len() {
                            "verify"
                        } else {
                            "persist"
                        }
                        .into(),
                    );
                }
            }
            "cancelled" => {
                checkpoint.current_step = Some("cancelled".into());
                checkpoint.next_step = None;
                checkpoint.completed = true;
                checkpoint.failure = Some(WorkflowFailure::new("cancelled", Some(status)));
            }
            "failed" | "timed_out" | "lost" => {
                checkpoint.current_step = Some("failed".into());
                checkpoint.next_step = None;
                checkpoint.completed = true;
                checkpoint.failure = Some(WorkflowFailure::new(
                    if status == "lost" {
                        "SessionUnavailable"
                    } else {
                        "command_terminal"
                    },
                    Some(status),
                ));
            }
            _ => return Ok(()),
        }
        workspace_git_ops::persist_agent_checkpoint(&self.adapter, &checkpoint)
    }

    pub fn has_running_execution(&self) -> bool {
        self.adapter.has_running_execution()
    }

    pub fn authorize_public_request(
        &self,
        mode: PermissionMode,
        name: &str,
        arguments: &Value,
    ) -> Result<(), FacadeCallError> {
        if !self.registry.contains(name) {
            return Err(FacadeCallError::Denied(FacadeDenied {
                reason: DenyReason::UnknownTool,
                capability: Capability::Unknown,
            }));
        }
        let decision = self.policy.decide_public(mode, name, arguments);
        if !decision.allowed {
            return Err(FacadeCallError::Denied(FacadeDenied {
                reason: decision
                    .deny_reason
                    .expect("denied policy decision contains reason"),
                capability: decision.descriptor.capability,
            }));
        }
        Ok(())
    }

    pub fn call_tool<F>(
        &mut self,
        mode: PermissionMode,
        name: &str,
        arguments: Value,
        request_id: Option<&Value>,
        project: F,
    ) -> Result<Value, FacadeCallError>
    where
        F: FnMut(CurrentTaskStatus),
    {
        self.call_tool_for_task(
            mode,
            name,
            arguments,
            TaskCallIdentity {
                request_id,
                task_id: TaskId::new(next_public_handle("lb-task")),
                owner_session: None,
            },
            project,
        )
    }

    pub(crate) fn call_tool_for_task<F>(
        &mut self,
        mode: PermissionMode,
        name: &str,
        arguments: Value,
        identity: TaskCallIdentity<'_>,
        mut project: F,
    ) -> Result<Value, FacadeCallError>
    where
        F: FnMut(CurrentTaskStatus),
    {
        let TaskCallIdentity {
            request_id,
            task_id,
            owner_session,
        } = identity;
        let kind = public_task_kind(name, &arguments);
        let summary = public_safe_summary(name, &arguments);
        if let Err(FacadeCallError::Denied(denied)) =
            self.authorize_public_request(mode, name, &arguments)
        {
            project(
                CurrentTaskStatus::project(kind, summary, TaskExecutionState::Blocked)
                    .expect("Blocked is valid"),
            );
            project(CurrentTaskStatus::Idle);
            return Err(FacadeCallError::Denied(denied));
        }
        if name != "task_control" {
            if let Err(error) = self.adapter.validate_workspace_identity() {
                project(
                    CurrentTaskStatus::project(kind, summary, TaskExecutionState::Blocked)
                        .expect("Blocked is valid"),
                );
                project(CurrentTaskStatus::Idle);
                return Ok(error.to_mcp_result());
            }
        }
        if !public_workspace_paths_valid(name, &arguments) {
            project(
                CurrentTaskStatus::project(kind, summary, TaskExecutionState::Blocked)
                    .expect("Blocked is valid"),
            );
            project(CurrentTaskStatus::Idle);
            return Ok(FacadeError::new(
                FacadeErrorCode::WorkspaceDenied,
                "工作区路径参数无效",
                false,
            )
            .to_mcp_result());
        }
        project(
            CurrentTaskStatus::project(kind, summary, TaskExecutionState::Running)
                .expect("Running is valid"),
        );
        let result = self.dispatch_for_task(
            mode,
            name,
            arguments,
            request_id,
            &task_id,
            owner_session.as_ref(),
        );
        match &result {
            Ok(value) if value.get("isError").and_then(Value::as_bool) == Some(true) => project(
                CurrentTaskStatus::project(
                    kind,
                    SafeTaskSummary::Omitted,
                    TaskExecutionState::Failed,
                )
                .expect("Failed is valid"),
            ),
            Err(_) => project(
                CurrentTaskStatus::project(
                    kind,
                    SafeTaskSummary::Omitted,
                    TaskExecutionState::Failed,
                )
                .expect("Failed is valid"),
            ),
            _ => {}
        }
        project(CurrentTaskStatus::Idle);
        Ok(result.unwrap_or_else(|error| error.to_mcp_result()))
    }

    #[cfg(test)]
    fn dispatch(
        &mut self,
        mode: PermissionMode,
        name: &str,
        arguments: Value,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        self.dispatch_for_task(
            mode,
            name,
            arguments,
            request_id,
            &TaskId::new(next_public_handle("lb-task")),
            None,
        )
    }

    fn dispatch_for_task(
        &mut self,
        mode: PermissionMode,
        name: &str,
        arguments: Value,
        request_id: Option<&Value>,
        task_id: &TaskId,
        owner_session: Option<&McpSessionId>,
    ) -> Result<Value, FacadeError> {
        match name {
            "workspace_context" => self.workspace_context(mode, arguments, request_id),
            "agent_workflow" => {
                self.agent_workflow(mode, arguments, request_id, task_id, owner_session)
            }
            "filesystem" => self.adapter.filesystem(arguments),
            "exec_command" => {
                self.exec_command(mode, arguments, request_id, task_id, owner_session)
            }
            "command_control" => self.command_control(arguments, request_id, owner_session),
            "git_workflow" => self.git_workflow(arguments, request_id),
            "document_workflow" => self.document_workflow(arguments, request_id),
            "view_image" => self.view_image(arguments, request_id),
            "task_control" => Ok(stable_success(
                json!({"delegated_to":"geminibridge_server_task_controller"}),
                "Task control delegated",
            )),
            _ => Err(FacadeError::new(
                FacadeErrorCode::CapabilityDenied,
                "未知 GeminiBridge public tool",
                false,
            )),
        }
    }

    pub(super) fn workspace_context(
        &mut self,
        mode: PermissionMode,
        arguments: Value,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        let detail = match arguments.get("detail") {
            None => "compact",
            Some(value) => match value.as_str() {
                Some("compact") => "compact",
                Some("full") => "full",
                _ => return Err(invalid_argument()),
            },
        };
        let mut result = self.adapter.workspace_context(request_id)?;
        let discovery = self.adapter.runtime_discovery();
        let policy_allowed_tools = V1_CORE_TOOL_NAMES
            .iter()
            .filter(|name| self.policy.public_tool_allowed_in_mode(mode, name))
            .map(|name| Value::String((*name).to_string()))
            .collect::<Vec<_>>();
        let mut public_tools = V1_CORE_TOOL_NAMES
            .iter()
            .map(|name| Value::String((*name).to_string()))
            .collect::<Vec<_>>();
        public_tools.push(Value::String("elevated_exec".into()));
        let data = result
            .pointer_mut("/structuredContent/data")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| {
                FacadeError::new(FacadeErrorCode::Internal, "工作区上下文投影无效", false)
            })?;
        data.insert(
            "shell_discovery".into(),
            discovery
                .get("shells")
                .cloned()
                .unwrap_or_else(|| json!({})),
        );
        data.insert(
            "capabilities".into(),
            json!({
                "public_tools":public_tools,
                "policy_allowed_tools":policy_allowed_tools,
                "tool_schema_projection":"stable",
                "shells":discovery.get("shells").cloned().unwrap_or_else(|| json!({})),
                "git":discovery.get("git").cloned().unwrap_or_else(|| json!({"available":false})),
                "bundled_python":discovery.get("bundled_python").cloned().unwrap_or_else(|| json!({"available":false})),
                "bundled_node":discovery.get("bundled_node").cloned().unwrap_or_else(|| json!({"available":false})),
                "elevated_route":{"available":false,"reason":"broker_state_required"}
            }),
        );
        data.insert("current_task".into(), self.task_aggregate_snapshot());
        data.insert("detail".into(), Value::String(detail.into()));
        data.insert(
            "coding_profile".into(),
            Value::String("coding-agent-v1".into()),
        );
        if detail == "full" {
            data.insert(
                "coding_capabilities".into(),
                json!([
                    "workspace_discovery",
                    "project_instructions",
                    "context_search",
                    "command_execution",
                    "persistent_task",
                    "resume",
                    "patch_edit",
                    "test_build",
                    "git_status_diff",
                    "cancellation",
                    "output_continuation",
                    "typed_errors"
                ]),
            );
        }
        Ok(result)
    }

    pub(super) fn policy_explanation(
        &self,
        mode: PermissionMode,
        tool_name: &str,
        arguments: &Value,
    ) -> Value {
        let decision = self.policy.decide_public(mode, tool_name, arguments);
        let (route, rule_category, remediation) = if decision.allowed {
            ("ordinary", "ordinary_allowed", "当前 ordinary route 可执行")
        } else {
            match decision.deny_reason {
                Some(
                    DenyReason::PrivilegedRouteNotAvailable | DenyReason::ElevatedExecNotReviewed,
                ) => (
                    "elevated_required",
                    "privileged_route",
                    "需要用户显式管理员授权与可用 Broker route",
                ),
                Some(DenyReason::ToolNotAllowedInMode | DenyReason::IndirectProcessExecInEdit) => (
                    "workspace_restricted",
                    "permission_mode",
                    "切换到允许该 ordinary capability 的用户权限模式",
                ),
                Some(DenyReason::VerbatimExecutionPath) => (
                    "workspace_restricted",
                    "workspace_boundary",
                    "使用普通 Win32 workspace 路径而不是 verbatim 路径",
                ),
                Some(DenyReason::ControlPlane | DenyReason::IndirectControlPlane) => (
                    "permanently_denied",
                    "control_plane",
                    "GeminiBridge control-plane 不允许由 MCP/AI 修改",
                ),
                Some(DenyReason::NetworkRouteNotAvailable) => (
                    "permanently_denied",
                    "network_policy",
                    "该网络路线未获当前 public capability 授权",
                ),
                Some(DenyReason::UnknownTool | DenyReason::IndirectUnknownCapability) | None => (
                    "permanently_denied",
                    "unknown_capability",
                    "使用当前 workspace_context.capabilities 中声明的稳定能力",
                ),
            }
        };
        json!({
            "allowed":decision.allowed,
            "route":route,
            "rule_category":rule_category,
            "remediation":remediation,
            "would_execute":false
        })
    }

    fn exec_command(
        &mut self,
        mode: PermissionMode,
        arguments: Value,
        request_id: Option<&Value>,
        task_id: &TaskId,
        owner_session: Option<&McpSessionId>,
    ) -> Result<Value, FacadeError> {
        let parsed =
            ExecCommandArguments::parse(arguments.clone()).map_err(|()| invalid_argument())?;
        if parsed.dry_run {
            let mut actual = arguments.clone();
            if let Some(actual) = actual.as_object_mut() {
                actual.remove("dry_run");
            }
            let mut explanation = self.policy_explanation(mode, "exec_command", &actual);
            if let Some(data) = explanation.as_object_mut() {
                data.insert("status".into(), Value::String("completed".into()));
            }
            return Ok(stable_success(
                explanation,
                "Command policy explained without execution",
            ));
        }
        let spec = ShellExecutionSpec {
            shell: parsed.shell,
            command: parsed.command,
            cwd: parsed.workdir,
            timeout_ms: parsed.timeout_ms,
            max_output_bytes: parsed.max_output_bytes,
        };
        self.adapter.execute_shell(
            ShellCommandRequest {
                execution: spec,
                yield_time_ms: parsed.yield_time_ms,
                stdin: parsed.stdin,
                owner_task_id: Some(task_id.to_string()),
                owner_session: owner_session.cloned(),
            },
            request_id,
        )
    }

    fn command_control(
        &mut self,
        arguments: Value,
        request_id: Option<&Value>,
        owner_session: Option<&McpSessionId>,
    ) -> Result<Value, FacadeError> {
        let object = object_args(&arguments)?;
        let action = required_string(object, "action")?;
        let action = match action {
            "poll" => CommandControlAction::Poll,
            "read" => CommandControlAction::Read,
            "write" => CommandControlAction::Write,
            "kill" => CommandControlAction::Kill,
            _ => return Err(invalid_argument()),
        };
        let allowed = match action {
            CommandControlAction::Poll => &["action", "session_id", "wait_ms"][..],
            CommandControlAction::Read => {
                &["action", "output_ref", "stream", "offset", "limit"][..]
            }
            CommandControlAction::Write => &["action", "session_id", "chars", "wait_ms"][..],
            CommandControlAction::Kill => &["action", "session_id", "signal", "wait_ms"][..],
        };
        ensure_only_keys(object, allowed)?;
        if let Some(owner_session) = owner_session {
            self.adapter
                .authorize_command_resource(action, object, owner_session)?;
        }
        match action {
            CommandControlAction::Read => {
                required_string(object, "output_ref")?;
            }
            CommandControlAction::Write => {
                required_string(object, "session_id")?;
                required_string(object, "chars")?;
            }
            CommandControlAction::Poll | CommandControlAction::Kill => {
                required_string(object, "session_id")?;
            }
        }
        let mut stable = object.clone();
        stable.remove("action");
        self.adapter
            .control_command(action, Value::Object(stable), request_id)
    }

    fn git_workflow(
        &mut self,
        arguments: Value,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        let object = object_args(&arguments)?;
        let action = match required_string(object, "action")? {
            "status" => GitWorkflowAction::Status,
            "diff" => GitWorkflowAction::Diff,
            "log" => GitWorkflowAction::Log,
            "show" => GitWorkflowAction::Show,
            "blame" => GitWorkflowAction::Blame,
            _ => return Err(invalid_argument()),
        };
        let allowed = match action {
            GitWorkflowAction::Status => {
                &["action", "path", "include_untracked", "max_entries"][..]
            }
            GitWorkflowAction::Diff => &[
                "action",
                "path",
                "paths",
                "staged",
                "unstaged",
                "context_lines",
                "max_bytes",
            ][..],
            GitWorkflowAction::Log => &["action", "path", "ref", "max_count", "skip"][..],
            GitWorkflowAction::Show => &[
                "action",
                "path",
                "paths",
                "rev",
                "context_lines",
                "max_bytes",
                "include_patch",
            ][..],
            GitWorkflowAction::Blame => &[
                "action",
                "path",
                "rev",
                "start_line",
                "end_line",
                "max_lines",
            ][..],
        };
        ensure_only_keys(object, allowed)?;
        if action == GitWorkflowAction::Blame {
            required_string(object, "path")?;
        }
        let mut stable = object.clone();
        stable.remove("action");
        self.adapter
            .git_workflow(action, Value::Object(stable), request_id)
    }

    fn document_workflow(
        &mut self,
        arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        let object = object_args(&arguments)?;
        let request = match required_string(object, "action")? {
            "inspect" => {
                ensure_only_keys(
                    object,
                    &["action", "path", "start_block", "max_blocks", "max_bytes"],
                )?;
                DocumentRequest::Inspect {
                    path: required_string(object, "path")?.to_string(),
                    start_block: optional_usize(object, "start_block", 1)?,
                    max_blocks: optional_usize(object, "max_blocks", 200)?,
                    max_bytes: optional_usize(object, "max_bytes", 1_048_576)?,
                }
            }
            "search" => {
                ensure_only_keys(
                    object,
                    &["action", "path", "query", "case_sensitive", "max_results"],
                )?;
                DocumentRequest::Search {
                    path: required_string(object, "path")?.to_string(),
                    query: required_string(object, "query")?.to_string(),
                    case_sensitive: optional_bool(object, "case_sensitive", false)?,
                    max_results: optional_usize(object, "max_results", 100)?,
                }
            }
            "create" => {
                ensure_only_keys(object, &["action", "path", "content", "source_format"])?;
                let path = required_string(object, "path")?;
                DocumentRequest::Create {
                    path: path.to_string(),
                    content: required_document_content(object)?.to_string(),
                    source_format: document_source_format(object, path)?,
                }
            }
            "edit" => {
                ensure_only_keys(object, &["action", "path", "expected_sha256", "edits"])?;
                DocumentRequest::Edit {
                    path: required_string(object, "path")?.to_string(),
                    expected_sha256: required_string(object, "expected_sha256")?.to_string(),
                    edits: document_edits(object)?,
                }
            }
            "convert" => {
                ensure_only_keys(object, &["action", "source", "path"])?;
                DocumentRequest::Convert {
                    source: required_string(object, "source")?.to_string(),
                    path: required_string(object, "path")?.to_string(),
                }
            }
            "rebuild" => {
                ensure_only_keys(
                    object,
                    &[
                        "action",
                        "path",
                        "content",
                        "source_format",
                        "expected_sha256",
                    ],
                )?;
                let path = required_string(object, "path")?;
                DocumentRequest::Rebuild {
                    path: path.to_string(),
                    content: required_document_content(object)?.to_string(),
                    source_format: document_source_format(object, path)?,
                    expected_sha256: required_string(object, "expected_sha256")?.to_string(),
                }
            }
            _ => return Err(invalid_argument()),
        };
        let action = match &request {
            DocumentRequest::Inspect { .. } => "inspect",
            DocumentRequest::Search { .. } => "search",
            DocumentRequest::Create { .. } => "create",
            DocumentRequest::Edit { .. } => "edit",
            DocumentRequest::Convert { .. } => "convert",
            DocumentRequest::Rebuild { .. } => "rebuild",
        };
        let result = self.adapter.execute_document(request)?;
        let data = serde_json::to_value(result).map_err(|_| {
            FacadeError::new(FacadeErrorCode::Internal, "文档结果无法序列化", false)
        })?;
        Ok(stable_success(data, document_success_summary(action)))
    }

    fn view_image(
        &mut self,
        arguments: Value,
        request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        self.adapter.inspect_image(arguments, request_id)
    }
}

#[cfg(test)]
mod tests;
