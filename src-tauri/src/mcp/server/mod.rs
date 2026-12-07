#[cfg(test)]
use std::collections::HashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, TryLockError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Map, Value, json};

use crate::control_plane::command_control::{
    CommandControlAction, CommandControlError, CommandControlRequest, CommandControlResult,
    CommandKillSignal, RuntimeCommandStatus, control_command_during_work,
};
#[cfg(test)]
use crate::control_plane::convergence::DesiredStateOwner;
use crate::control_plane::convergence::StructuredPathAuthority;
#[cfg(test)]
use crate::control_plane::convergence::{
    ConvergenceSnapshot, DesiredState, DesiredWorkspace, ObservedState,
    ServiceIntent,
};
use crate::control_plane::execution_registry::{ExecutionRegistry, ExecutionRegistryError};
use crate::control_plane::owner::ControlPlane;
use crate::control_plane::request_registry::{
    ActiveRequestState, RequestCancellationTarget, RequestRegistry,
};
use crate::control_plane::scheduler::{Scheduler, SchedulerAdmissionError, SchedulerLane};
use crate::control_plane::session_registry::{
    MCP_SESSION_TTL_MS, SessionInsertError, SessionReaper, SessionRecord, SessionRegistry,
};
use crate::control_plane::snapshot::{
    AuthorityProjection, ControlPlaneSnapshotReader, ProjectionAvailability, TaskAggregate,
};
use crate::control_plane::task_registry::TaskRegistry;
use crate::control_plane::workflow_checkpoint::WorkflowCheckpointStore;
use crate::diagnostics::error::{
    ErrorDiagnostic, mcp_invalid, mcp_unavailable, mcp_unknown, transport_unavailable,
};
use crate::diagnostics::{
    record_mcp_request_error, record_mcp_request_result, record_mcp_request_start,
};
use crate::domain::{
    ErrorCategory, ExecutionTerminal, LifecycleState, McpSessionId, OperationError, PublicSessionId,
    RequestKey, RpcRequestId, TaskId, TerminalOutcome,
};
#[cfg(test)]
use crate::privilege::PrivilegedFilesystemResult;
use crate::privilege::{
    AdministratorFilesystemAction, AdministratorFilesystemErrorCode, AdministratorFilesystemKind,
    AdministratorFilesystemResult, AdministratorFilesystemSortBy, AdministratorFilesystemSortOrder,
    AdministratorFilesystemSpec, AdministratorWorkspacePathField, ElevatedExecOutcome,
    ElevatedExecSpec, PrivilegedExecError, PrivilegedExecution, PrivilegedFilesystemSpec,
};
use crate::state::{
    Capability, CurrentTask, CurrentTaskStatus, CurrentTaskTiming, LastToolTiming, PermissionMode,
    PrivilegeState, RuntimeState, SafeTaskSummary, TaskExecutionState, TaskKind,
};

use super::client_auth::ClientAuthenticator;
use super::facade::{
    AGENT_API_REVISION, AgentFacade, CodingRuntimeHealth, CodingToolsRuntimeAdapter,
    FacadeCallError, FacadeDenied, FacadeError, FacadeErrorCode, FilesystemAction,
    FilesystemRequest, TaskCallIdentity, normalize_path_authority_error, parse_filesystem_request,
    public_command_stderr, public_error_output_schema, public_safe_summary, public_task_kind,
    run_workspace_filesystem_with_authority, stable_command_error, stable_public_tool_catalog,
    stable_success, validate_workspace_context_probe,
};
use super::http::{McpCancellationClient, McpHealthClient};
use super::observation::{WorkspaceObservationSeed, render_workspace_context};
use super::runtime::{CodingToolsRuntime, CodingToolsRuntimeError};
use crate::execution::policy::CapabilityPolicy;
use crate::execution::shell::{ShellExecutionSpec, ShellExecutor, ShellSelector};
use crate::filesystem::policy::FilesystemPathPolicy;
use crate::filesystem::service::FilesystemCancellation;
use crate::workspace::path_authority::WorkspaceResolver;

pub(super) const CURRENT_PROTOCOL_VERSION: &str = "2025-11-25";
const COMPATIBLE_PROTOCOL_VERSION: &str = "2025-06-18";
const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_CHUNKED_WIRE_BYTES: usize = MAX_BODY_BYTES * 2 + MAX_HEADER_BYTES;
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(3);
const ACCEPT_IDLE: Duration = Duration::from_millis(10);
const MAX_DOWNSTREAM_MCP_SESSIONS: usize = 64;
const MAX_CONNECTION_WORKERS: usize = 64;
static PRIVILEGED_REQUEST_GENERATION: AtomicU64 = AtomicU64::new(1);

pub(super) struct ConnectionContext<'a> {
    authenticator: &'a ClientAuthenticator,
    guard: &'a Mutex<AgentFacade<CodingToolsRuntimeAdapter>>,
    public_policy: &'a RwLock<CapabilityPolicy>,
    cancellation: &'a McpCancellationClient,
    policy_state: &'a PolicyStateSource,
    workspace_observation: &'a WorkspaceObservationSeed,
    observed_workspace: &'a Path,
    current_task: &'a CurrentTaskProjection,
    executions: &'a ExecutionRegistry,
    tasks: &'a TaskRegistry,
    scheduler: &'a Scheduler,
    sessions: &'a SessionRegistry,
    requests: &'a RequestRegistry,
    privileged: Option<&'a Arc<dyn PrivilegedExecution>>,
    stopping: &'a AtomicBool,
}

pub(super) struct ElevatedCallContext<'a> {
    guard: &'a Mutex<AgentFacade<CodingToolsRuntimeAdapter>>,
    privileged: Option<&'a Arc<dyn PrivilegedExecution>>,
    current_task: &'a RegisteredTaskProjection,
    requests: &'a RequestRegistry,
    stopping: &'a AtomicBool,
}

pub(super) struct AdministratorFilesystemContext<'a> {
    guard: &'a Mutex<AgentFacade<CodingToolsRuntimeAdapter>>,
    workspace: &'a Path,
    privileged: Option<&'a Arc<dyn PrivilegedExecution>>,
    current_task: &'a RegisteredTaskProjection,
    requests: &'a RequestRegistry,
    stopping: &'a AtomicBool,
}

pub(super) struct WorkspaceFilesystemContext<'a> {
    guard: &'a Mutex<AgentFacade<CodingToolsRuntimeAdapter>>,
    current_task: &'a RegisteredTaskProjection,
    requests: &'a RequestRegistry,
    stopping: &'a AtomicBool,
}

pub(super) struct TaskControlContext<'a> {
    guard: &'a Mutex<AgentFacade<CodingToolsRuntimeAdapter>>,
    public_policy: &'a RwLock<CapabilityPolicy>,
    cancellation: &'a McpCancellationClient,
    current_task: &'a CurrentTaskProjection,
    executions: &'a ExecutionRegistry,
    tasks: &'a TaskRegistry,
    scheduler: &'a Scheduler,
    observed_workspace: &'a Path,
    requests: &'a RequestRegistry,
    privileged: Option<&'a Arc<dyn PrivilegedExecution>>,
}

pub(super) struct ServeContext {
    authenticator: ClientAuthenticator,
    guard: Arc<Mutex<AgentFacade<CodingToolsRuntimeAdapter>>>,
    public_policy: Arc<RwLock<CapabilityPolicy>>,
    cancellation: McpCancellationClient,
    control_plane: ControlPlane,
    policy_state: PolicyStateSource,
    workspace_observation: Arc<WorkspaceObservationSeed>,
    observed_workspace: PathBuf,
    current_task: CurrentTaskProjection,
    privileged: Option<Arc<dyn PrivilegedExecution>>,
    shutdown: mpsc::Receiver<()>,
}

#[derive(Clone)]
pub(super) enum PolicyStateSource {
    Published(ControlPlaneSnapshotReader),
    #[cfg(test)]
    Simulated {
        desired: DesiredStateOwner,
        workspace: PathBuf,
        privileged: Option<Arc<dyn PrivilegedExecution>>,
    },
}

#[derive(Clone)]
pub(super) struct PolicyControlState {
    revision: u64,
    authority: AuthorityProjection,
    work_authorized: bool,
    runtime: Option<RuntimeState>,
}

impl PolicyStateSource {
    fn read(&self) -> Option<PolicyControlState> {
        match self {
            Self::Published(reader) => {
                let snapshot = reader.read();
                let authority = &snapshot.authority;
                if authority.availability() != ProjectionAvailability::Ready || authority.is_stale()
                {
                    return None;
                }
                Some(PolicyControlState {
                    revision: snapshot.revision,
                    authority: authority.value()?.clone(),
                    work_authorized: snapshot.work_is_authorized(),
                    runtime: (snapshot.runtime.availability() == ProjectionAvailability::Ready
                        && !snapshot.runtime.is_stale())
                    .then(|| {
                        snapshot
                            .runtime
                            .value()
                            .map(|runtime| runtime.state.clone())
                    })
                    .flatten(),
                })
            }
            #[cfg(test)]
            Self::Simulated {
                desired,
                workspace,
                privileged,
            } => {
                let broker = privileged
                    .as_ref()
                    .map(|gateway| gateway.state())
                    .unwrap_or(PrivilegeState::Disabled);
                let convergence = ConvergenceSnapshot::derive(
                    desired.snapshot(),
                    ObservedState {
                        broker: broker.clone(),
                        runtime: crate::state::RuntimeState::Ready,
                        workspace: Some(workspace.clone()),
                                },
                );
                Some(PolicyControlState {
                    revision: convergence.desired_revision,
                    authority: AuthorityProjection {
                        desired: convergence.effective.authority.configured,
                        effective: convergence.effective.authority.execution,
                        broker,
                        structured_paths: convergence.effective.authority.structured_paths,
                        reconciliation: convergence.effective.authority.reconciliation,
                    },
                    work_authorized: convergence.effective.work_is_authorized(),
                    runtime: Some(RuntimeState::Ready),
                })
            }
        }
    }
}

pub type CurrentTaskWake = Arc<dyn Fn() + Send + Sync + 'static>;

struct CurrentTaskProjectionInner {
    tasks: TaskRegistry,
    wake: Option<CurrentTaskWake>,
}

/// Read-only UI adapter over the authoritative TaskRegistry.
#[derive(Clone)]
pub struct CurrentTaskProjection(Arc<CurrentTaskProjectionInner>);

pub(in crate::mcp) struct RegisteredTaskProjection {
    task_id: TaskId,
    tasks: TaskRegistry,
    presentation: CurrentTaskProjection,
}

impl Drop for RegisteredTaskProjection {
    fn drop(&mut self) {
        let _ = self.tasks.finish(&self.task_id, TerminalOutcome::Lost);
        self.presentation.wake();
    }
}

impl RegisteredTaskProjection {
    fn new(task_id: TaskId, tasks: TaskRegistry, presentation: CurrentTaskProjection) -> Self {
        Self {
            task_id,
            tasks,
            presentation,
        }
    }

    fn project(&self, status: CurrentTaskStatus) {
        match &status {
            CurrentTaskStatus::Idle => {
                let _ = self.tasks.finish(&self.task_id, TerminalOutcome::Completed);
            }
            CurrentTaskStatus::Active(task) => match task.state {
                TaskExecutionState::Running => {
                    let _ = self.tasks.mark_running(&self.task_id);
                }
                TaskExecutionState::AwaitingAuthorization | TaskExecutionState::Blocked => {
                    let _ = self.tasks.finish(&self.task_id, TerminalOutcome::Blocked);
                }
                TaskExecutionState::Failed => {
                    let _ = self.tasks.finish(&self.task_id, TerminalOutcome::Failed);
                }
                TaskExecutionState::Cancelled => {
                    let _ = self.tasks.finish(&self.task_id, TerminalOutcome::Cancelled);
                }
                TaskExecutionState::Idle => {}
            },
        }
        self.presentation.wake();
    }

    fn finish(&self, outcome: TerminalOutcome) {
        let _ = self.tasks.finish(&self.task_id, outcome);
        self.presentation.wake();
    }
}

impl Default for CurrentTaskProjection {
    fn default() -> Self {
        Self::new(TaskRegistry::default(), None)
    }
}

impl fmt::Debug for CurrentTaskProjection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CurrentTaskProjection")
            .field(&self.snapshot())
            .finish()
    }
}

impl CurrentTaskProjection {
    pub(crate) fn new(tasks: TaskRegistry, wake: Option<CurrentTaskWake>) -> Self {
        Self(Arc::new(CurrentTaskProjectionInner { tasks, wake }))
    }

    pub fn snapshot(&self) -> CurrentTaskStatus {
        self.0
            .tasks
            .latest_active()
            .filter(|task| task.lifecycle == LifecycleState::Running)
            .map(|task| {
                CurrentTaskStatus::Active(CurrentTask {
                    kind: task.kind,
                    summary: task.summary,
                    state: TaskExecutionState::Running,
                })
            })
            .unwrap_or_default()
    }

    fn latest_snapshot(&self) -> CurrentTaskStatus {
        self.snapshot()
    }

    pub fn timing_snapshot(&self) -> CurrentTaskTiming {
        let active = self.0.tasks.latest_active();
        let status = active
            .as_ref()
            .filter(|task| task.lifecycle == LifecycleState::Running)
            .map(|task| {
                CurrentTaskStatus::Active(CurrentTask {
                    kind: task.kind,
                    summary: task.summary.clone(),
                    state: TaskExecutionState::Running,
                })
            })
            .unwrap_or_default();
        let now = unix_time_ms();
        CurrentTaskTiming {
            status,
            elapsed_ms: active
                .filter(|task| task.lifecycle == LifecycleState::Running)
                .map(|task| now.saturating_sub(task.created_at_ms)),
            last_tool: self.0.tasks.latest_terminal().map(|task| LastToolTiming {
                kind: task.kind,
                summary: task.summary,
                age_ms: now.saturating_sub(task.updated_at_ms),
            }),
        }
    }

    fn wake(&self) {
        if let Some(wake) = self.0.wake.as_ref() {
            wake();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyEnforcementError {
    AuthenticationUnavailable,
    BindFailed,
    UpstreamCancellationUnavailable,
    UpstreamHealthUnavailable,
    UpstreamFacadeNegotiationFailed,
    ThreadSpawnFailed,
    ThreadTerminated,
}

impl fmt::Display for PolicyEnforcementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthenticationUnavailable => {
                f.write_str("policy enforcement client authentication is unavailable")
            }
            Self::BindFailed => f.write_str("policy enforcement loopback bind failed"),
            Self::UpstreamCancellationUnavailable => {
                f.write_str("policy enforcement upstream MCP cancellation client is unavailable")
            }
            Self::UpstreamHealthUnavailable => {
                f.write_str("policy enforcement upstream MCP health client is unavailable")
            }
            Self::UpstreamFacadeNegotiationFailed => {
                f.write_str("policy enforcement upstream facade negotiation failed")
            }
            Self::ThreadSpawnFailed => f.write_str("policy enforcement thread could not start"),
            Self::ThreadTerminated => {
                f.write_str("policy enforcement thread terminated unexpectedly")
            }
        }
    }
}

impl std::error::Error for PolicyEnforcementError {}

pub struct PolicyEnforcementRuntime {
    port: u16,
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    authenticator: ClientAuthenticator,
    control_plane: ControlPlane,
    current_task: CurrentTaskProjection,
    guard: Option<Arc<Mutex<AgentFacade<CodingToolsRuntimeAdapter>>>>,
    public_policy: Arc<RwLock<CapabilityPolicy>>,
    #[cfg(test)]
    test_desired_state: Option<DesiredStateOwner>,
    health_client: McpHealthClient,
    health_workspace: PathBuf,
    shutdown: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<AgentFacade<CodingToolsRuntimeAdapter>>>,
}

impl fmt::Debug for PolicyEnforcementRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PolicyEnforcementRuntime")
            .field("endpoint", &self.endpoint())
            .field("running", &self.is_running())
            .field("current_task", &self.current_task.snapshot())
            .finish()
    }
}

impl PolicyEnforcementRuntime {
    #[cfg(test)]
    pub fn start(
        coding_runtime: CodingToolsRuntime,
        policy: CapabilityPolicy,
        permission_mode: PermissionMode,
    ) -> Result<Self, PolicyEnforcementError> {
        Self::start_test(coding_runtime, policy, permission_mode, None, None)
    }

    #[cfg(test)]
    pub fn start_with_wake(
        coding_runtime: CodingToolsRuntime,
        policy: CapabilityPolicy,
        permission_mode: PermissionMode,
        wake: CurrentTaskWake,
    ) -> Result<Self, PolicyEnforcementError> {
        Self::start_test(coding_runtime, policy, permission_mode, None, Some(wake))
    }

    #[cfg(test)]
    pub fn start_with_privilege(
        coding_runtime: CodingToolsRuntime,
        policy: CapabilityPolicy,
        permission_mode: PermissionMode,
        privileged: Arc<dyn PrivilegedExecution>,
    ) -> Result<Self, PolicyEnforcementError> {
        Self::start_test(
            coding_runtime,
            policy,
            permission_mode,
            Some(privileged),
            None,
        )
    }

    #[cfg(test)]
    pub fn start_with_privilege_and_wake(
        coding_runtime: CodingToolsRuntime,
        policy: CapabilityPolicy,
        permission_mode: PermissionMode,
        privileged: Arc<dyn PrivilegedExecution>,
        wake: CurrentTaskWake,
    ) -> Result<Self, PolicyEnforcementError> {
        Self::start_test(
            coding_runtime,
            policy,
            permission_mode,
            Some(privileged),
            Some(wake),
        )
    }

    pub fn start_with_control_plane(
        coding_runtime: CodingToolsRuntime,
        policy: CapabilityPolicy,
        snapshot_reader: ControlPlaneSnapshotReader,
        privileged: Option<Arc<dyn PrivilegedExecution>>,
        wake: Option<CurrentTaskWake>,
    ) -> Result<Self, PolicyEnforcementError> {
        Self::start_inner(
            coding_runtime,
            policy,
            PolicyStateSource::Published(snapshot_reader),
            privileged,
            wake,
            ClientAuthenticator::generated()
                .map_err(|_| PolicyEnforcementError::AuthenticationUnavailable)?,
        )
    }

    #[cfg(test)]
    fn start_test(
        coding_runtime: CodingToolsRuntime,
        policy: CapabilityPolicy,
        permission_mode: PermissionMode,
        privileged: Option<Arc<dyn PrivilegedExecution>>,
        wake: Option<CurrentTaskWake>,
    ) -> Result<Self, PolicyEnforcementError> {
        let workspace = coding_runtime.workspace().to_path_buf();
        let desired_state = DesiredStateOwner::default();
        desired_state.replace(DesiredState {
            permission: permission_mode,
            workspace: Some(DesiredWorkspace::for_runtime_path(&workspace)),
            services: ServiceIntent::Enabled,
        });
        let policy_state = PolicyStateSource::Simulated {
            desired: desired_state.clone(),
            workspace,
            privileged: privileged.as_ref().map(Arc::clone),
        };
        Self::start_inner(
            coding_runtime,
            policy,
            policy_state,
            privileged,
            wake,
            ClientAuthenticator::disabled_for_isolated_unit_test(),
        )
    }

    fn start_inner(
        coding_runtime: CodingToolsRuntime,
        policy: CapabilityPolicy,
        policy_state: PolicyStateSource,
        privileged: Option<Arc<dyn PrivilegedExecution>>,
        wake: Option<CurrentTaskWake>,
        authenticator: ClientAuthenticator,
    ) -> Result<Self, PolicyEnforcementError> {
        let public_policy = Arc::new(RwLock::new(policy.clone()));
        let health_workspace = coding_runtime.workspace().to_path_buf();
        let cancellation = coding_runtime
            .cancellation_client()
            .map_err(|_| PolicyEnforcementError::UpstreamCancellationUnavailable)?;
        let health_client = coding_runtime
            .health_client()
            .map_err(|_| PolicyEnforcementError::UpstreamHealthUnavailable)?;
        let control_plane = ControlPlane::for_workspace(&health_workspace)
            .map_err(|_| PolicyEnforcementError::UpstreamFacadeNegotiationFailed)?;
        #[cfg(test)]
        let test_desired_state = match &policy_state {
            PolicyStateSource::Simulated { desired, .. } => Some(desired.clone()),
            PolicyStateSource::Published(_) => None,
        };
        let guard = AgentFacade::from_coding_runtime_with_executions(
            coding_runtime,
            policy,
            control_plane.executions(),
        )
        .map_err(|_| PolicyEnforcementError::UpstreamFacadeNegotiationFailed)?;
        let workspace_observation = Arc::new(
            guard
                .workspace_observation_seed()
                .map_err(|_| PolicyEnforcementError::UpstreamFacadeNegotiationFailed)?,
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|_| PolicyEnforcementError::BindFailed)?;
        listener
            .set_nonblocking(true)
            .map_err(|_| PolicyEnforcementError::BindFailed)?;
        let port = listener
            .local_addr()
            .map_err(|_| PolicyEnforcementError::BindFailed)?
            .port();
        let thread_control_plane = control_plane.clone();
        let current_task = CurrentTaskProjection::new(control_plane.tasks(), wake);
        let thread_workspace = health_workspace.clone();
        let thread_policy_state = policy_state.clone();
        let thread_task = current_task.clone();
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let guard = Arc::new(Mutex::new(guard));
        let thread_guard = Arc::clone(&guard);
        let thread_policy = Arc::clone(&public_policy);
        let thread_authenticator = authenticator.clone();
        let thread = thread::Builder::new()
            .name("webridge-mcp-policy".into())
            .spawn(move || {
                serve(
                    listener,
                    ServeContext {
                        authenticator: thread_authenticator,
                        guard: thread_guard,
                        public_policy: thread_policy,
                        cancellation,
                        control_plane: thread_control_plane,
                        policy_state: thread_policy_state,
                        workspace_observation,
                        observed_workspace: thread_workspace,
                        current_task: thread_task,
                        privileged,
                        shutdown: shutdown_rx,
                    },
                )
            })
            .map_err(|_| PolicyEnforcementError::ThreadSpawnFailed)?;
        Ok(Self {
            port,
            authenticator,
            control_plane,
            current_task,
            guard: Some(guard),
            public_policy,
            #[cfg(test)]
            test_desired_state,
            health_client,
            health_workspace,
            shutdown: Some(shutdown_tx),
            thread: Some(thread),
        })
    }

    pub const fn port(&self) -> u16 {
        self.port
    }

    pub fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn test_client_authorization_header(&self) -> Option<String> {
        self.authenticator.test_authorization_header()
    }

    #[cfg(test)]
    pub fn set_simulated_permission_for_test(&self, mode: PermissionMode) {
        self.test_desired_state
            .as_ref()
            .expect("simulated policy state")
            .set_permission(mode);
    }

    pub fn replace_policy(&self, policy: CapabilityPolicy) -> Result<(), PolicyEnforcementError> {
        let Some(guard) = self.guard.as_ref() else {
            return Err(PolicyEnforcementError::ThreadTerminated);
        };
        let mut public_policy = self
            .public_policy
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace_policy(policy.clone());
        *public_policy = policy;
        Ok(())
    }

    pub fn current_task_projection(&self) -> CurrentTaskProjection {
        self.current_task.clone()
    }

    pub fn task_aggregate_snapshot(&self) -> Value {
        let executions = self.control_plane.executions();
        let aggregate = match self.guard.as_ref() {
            None => task_control_snapshot_with_terminal(
                &self.current_task.latest_snapshot(),
                &executions,
            ),
            Some(guard) => match guard.try_lock() {
                Ok(guard) => guard.task_aggregate_snapshot(),
                Err(TryLockError::WouldBlock) => task_control_snapshot_with_terminal(
                    &self.current_task.latest_snapshot(),
                    &executions,
                ),
                Err(TryLockError::Poisoned(error)) => error.into_inner().task_aggregate_snapshot(),
            },
        };
        merge_control_plane_activity(
            aggregate,
            &self.control_plane.tasks(),
            &executions,
            &self.control_plane.scheduler(),
        )
    }

    pub(crate) fn control_plane_activity_snapshot(&self) -> TaskAggregate {
        let running_executions = self.control_plane.executions().running();
        let running_task_ids = running_executions
            .iter()
            .map(|execution| execution.task_id.clone())
            .collect();
        TaskAggregate {
            foreground_task: self.control_plane.tasks().latest_active(),
            detached_execution: running_executions.into_iter().last(),
            last_task: self
                .control_plane
                .tasks()
                .latest_terminal_excluding(&running_task_ids),
            last_execution: self.control_plane.executions().latest_terminal(),
            scheduler: self.control_plane.scheduler().snapshot(),
        }
    }

    pub fn is_running(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
    }

    pub fn upstream_root_is_running(
        &self,
    ) -> Result<Option<bool>, super::runtime::CodingToolsRuntimeError> {
        let Some(guard) = self.guard.as_ref() else {
            return Ok(Some(false));
        };
        match guard.try_lock() {
            Ok(guard) => guard.runtime_root_is_running(),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Poisoned(error)) => error.into_inner().runtime_root_is_running(),
        }
    }

    pub fn coding_runtime_health(&self) -> Result<Option<CodingRuntimeHealth>, FacadeError> {
        match self
            .health_client
            .probe_default_cwd(Duration::from_millis(750))
        {
            Ok(raw) if validate_workspace_context_probe(&raw, &self.health_workspace).is_ok() => {
                Ok(Some(CodingRuntimeHealth {
                    state: super::facade::CodingRuntimeHealthState::Ready,
                    root_process_alive: true,
                    authenticated_mcp: true,
                    fault: None,
                }))
            }
            Ok(_) => Ok(Some(CodingRuntimeHealth {
                state: super::facade::CodingRuntimeHealthState::Fault,
                root_process_alive: true,
                authenticated_mcp: false,
                fault: Some(crate::state::RuntimeFault::ConfigurationInvalid),
            })),
            Err(error) => {
                let state = match error {
                    CodingToolsRuntimeError::ConnectionUnavailable
                    | CodingToolsRuntimeError::HttpStatus(_)
                    | CodingToolsRuntimeError::HealthTimeout => {
                        super::facade::CodingRuntimeHealthState::Recovering
                    }
                    _ => super::facade::CodingRuntimeHealthState::Fault,
                };
                let root_process_alive = self
                    .upstream_root_is_running()
                    .ok()
                    .flatten()
                    .unwrap_or(true);
                Ok(Some(CodingRuntimeHealth {
                    state,
                    root_process_alive,
                    authenticated_mcp: false,
                    fault: Some(error.runtime_fault()),
                }))
            }
        }
    }

    pub fn take_coding_runtime_fault(&self) -> Option<crate::state::RuntimeFault> {
        let guard = self.guard.as_ref()?;
        match guard.try_lock() {
            Ok(mut guard) => guard.take_runtime_fault(),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Poisoned(error)) => error.into_inner().take_runtime_fault(),
        }
    }

    pub fn stop(mut self) -> Result<CodingToolsRuntime, PolicyEnforcementError> {
        self.signal_shutdown();
        drop(self.guard.take());
        let thread = self
            .thread
            .take()
            .ok_or(PolicyEnforcementError::ThreadTerminated)?;
        let guard = thread
            .join()
            .map_err(|_| PolicyEnforcementError::ThreadTerminated)?;
        Ok(guard.into_runtime())
    }

    fn signal_shutdown(&mut self) {
        if let Some(sender) = self.shutdown.take() {
            let _ = sender.send(());
        }
    }
}

impl Drop for PolicyEnforcementRuntime {
    fn drop(&mut self) {
        self.signal_shutdown();
        drop(self.guard.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

mod connection;
mod listener;
pub(super) mod protocol;
pub(super) mod tasks_and_routes;
#[cfg(all(test, windows))]
mod tests;

pub(super) use connection::handle_connection;
use listener::serve;
pub(super) use listener::{configure_accepted_stream, settle_closed_session};
#[allow(unused_imports)]
pub(crate) use protocol::{HttpReadError, HttpRequest, read_request};
#[allow(unused_imports)]
pub(super) use protocol::{
    finalize_response_diagnostic, finalize_special_handler_request, read_chunked_body,
    read_content_length_body, request_diagnostic_key, write_empty, write_http_diagnostic_error,
    write_json, write_mcp_http_error, write_response, write_rpc_error, write_rpc_result,
    write_sse_notification,
};
#[allow(unused_imports)]
pub(super) use tasks_and_routes::{adopt_public_command_session, enrich_workspace_context_privilege, handle_task_control, task_control_list, task_control_get_by_id, wait_for_task_cancel_settlement, cancel_task_id_argument, cancellable_task_ids, select_cancellable_task, task_is_cancellable, task_is_cancellable_owned, runtime_cancellation_terminal, direct_command_control_during_work, direct_command_result_to_mcp, task_control_snapshot_with_terminal, unix_time_ms, workflow_activity_value, merge_control_plane_activity, registered_task_activity_value, running_execution_activity_value, latest_registry_activity, task_control_snapshot, stable_tool_catalog, stable_tool_catalog_signature, elevation_required_result, privileged_filesystem_unavailable_result, filesystem_task_kind, project_filesystem_task, finish_filesystem_task, handle_workspace_filesystem, append_elevated_exec_tool, elevated_exec_output_schema, elevated_exec_error_output_schema, project_elevated_task, finish_elevated_task, ElevatedExecRoute, elevated_exec_spec, handle_administrator_filesystem, administrator_filesystem_spec, validate_workspace_side_path, administrator_absolute_path, administrator_filesystem_result_data, administrator_filesystem_error_result, handle_elevated_exec, inline_output, request_id, rpc_request_id_from_json, rpc_request_id_to_json, request_key_from_json, command_control_public_session, is_work_tool, scheduler_lane, task_terminal_outcome, normalize_accepted_request_cancellation, operation_error_from_facade_result, valid_downstream_request_id, registered_request_for_transport_cancel, activate_request_target, spawn_runtime_cancellation_relay, next_private_request_id, cancel_registered_request};
