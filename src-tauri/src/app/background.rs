use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, TryLockError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::control_plane::convergence::{
    ConvergenceSnapshot, DesiredState, DesiredStateOwner, DesiredWorkspace,
    EffectiveWorkspaceAuthority, ObservedState, ReconcilePlan, Reconciler,
    RuntimeReconcileAction, ServiceIntent,
};
use crate::control_plane::snapshot::{
    AuthorityProjection, ControlPlaneSnapshot, ControlPlaneSnapshotOwner,
    EffectiveAvailability, LastToolProjection, OutageProjection, ProjectionSection,
    RuntimeProjection, SettingsProjection, SnapshotDraft, TaskAggregate, WorkspaceProjection,
};
use crate::control_plane::update::{UpdateStartError, UpdateStateOwner};
use crate::diagnostics::{
    DiagnosticsOutageInput, record_recovery_attempt_event, record_runtime_user_events,
};
use crate::domain::{
    ErrorCategory, FaultSource, GitHubRepository, OperationError, PersistentFault,
    UpdateCheckTrigger, UpdateLifecycle,
};
#[cfg(windows)]
use crate::mcp::{
    CurrentTaskWake, InternalBearer, ProductionRuntimeConfig, ProductionRuntimeDriver,
};
use crate::privilege::PrivilegeController;
#[cfg(windows)]
use crate::privilege::{SESSION_NONCE_BYTES, random_session_nonce};
use crate::runtime::{
    AutoRecoveryRuntime, OrchestratorError, RecoveryAttemptEvent, RecoveryCancellation,
    RecoveryClock, RecoveryController, RecoveryOutcome, RuntimeDriver, RuntimeOrchestrator,
    RuntimeOutage, SystemRecoveryClock, WorkspaceSwitchError,
};
use crate::state::PrivilegeFault;
#[cfg(windows)]
use crate::state::{
    CurrentTaskStatus, LastToolTiming, PermissionMode, PrivilegeState, RuntimeComponent,
    RuntimeFault, RuntimeState,
};
use std::path::{Path, PathBuf};

use super::update::UpdateChecker;

#[path = "background_events.rs"]
mod background_events;
mod projection;

pub use background_events::DesktopBackendHandle;
use background_events::record_desktop_runtime_events;
use projection::{next_projection_display_wait, publish_control_plane_observation, settings_snapshot_draft};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupMode {
    Foreground,
    Background,
}

impl StartupMode {
    pub fn from_args<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        if args
            .into_iter()
            .any(|arg| arg.as_ref() == OsStr::new("--background"))
        {
            Self::Background
        } else {
            Self::Foreground
        }
    }

    pub const fn creates_main_window_at_startup(self) -> bool {
        matches!(self, Self::Foreground)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundRecoveryAction {
    None,
    ShowFinalErrorWindow,
}

pub const fn attention_action(user_attention_required: bool) -> BackgroundRecoveryAction {
    if user_attention_required {
        BackgroundRecoveryAction::ShowFinalErrorWindow
    } else {
        BackgroundRecoveryAction::None
    }
}

pub const fn recovery_action(outcome: &RecoveryOutcome) -> BackgroundRecoveryAction {
    match outcome {
        RecoveryOutcome::Exhausted {
            user_attention_required,
            ..
        }
        | RecoveryOutcome::NonRecoverable {
            user_attention_required,
            ..
        } => attention_action(*user_attention_required),
        RecoveryOutcome::Recovered { .. } => BackgroundRecoveryAction::None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopExitError {
    Runtime,
    Privilege,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopRuntimeStartError {
    AlreadyRegistered,
    Runtime(OrchestratorError),
}

impl std::fmt::Display for DesktopRuntimeStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRegistered => f.write_str("desktop runtime is already registered"),
            Self::Runtime(error) => write!(f, "desktop runtime start failed: {error}"),
        }
    }
}

impl std::error::Error for DesktopRuntimeStartError {}

#[derive(Debug)]
pub enum DesktopRuntimeReconcileError<E> {
    Configuration(E),
    Start(DesktopRuntimeStartError),
    Control(DesktopRuntimeControlError),
    WaitingForObservation,
}

pub trait ExitRuntime {
    fn stop_runtime(&mut self) -> Result<(), DesktopExitError>;

    fn runtime_snapshot(&self) -> DesktopRuntimeSnapshot {
        DesktopRuntimeSnapshot::inactive()
    }

    fn task_aggregate_snapshot(&self) -> TaskAggregate {
        TaskAggregate::idle()
    }

    fn switch_workspace(&mut self, _candidate: &Path) -> Result<(), DesktopRuntimeControlError> {
        Err(DesktopRuntimeControlError::NoActiveRuntime)
    }

    fn manual_retry(&mut self) -> Result<RecoveryOutcome, DesktopRuntimeControlError> {
        Err(DesktopRuntimeControlError::NoActiveOutage)
    }

    fn monitor_recovery(&mut self) -> Option<RecoveryOutcome> {
        None
    }

    fn monitor_recovery_with_observer(
        &mut self,
        _observer: &mut dyn FnMut(RecoveryAttemptEvent),
    ) -> Option<RecoveryOutcome> {
        self.monitor_recovery()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopOutageSnapshot {
    pub generation: u64,
    pub request_id: String,
    pub component: RuntimeComponent,
    pub fault: RuntimeFault,
    pub user_attention_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopRuntimeSnapshot {
    pub active: bool,
    pub state: RuntimeState,
    pub current_task: CurrentTaskStatus,
    pub current_task_elapsed_ms: Option<u64>,
    pub last_tool: Option<LastToolTiming>,
    pub configured_workspace: Option<PathBuf>,
    pub outage: Option<DesktopOutageSnapshot>,
}

impl DesktopRuntimeSnapshot {
    fn inactive() -> Self {
        Self {
            active: false,
            state: RuntimeState::Stopped,
            current_task: CurrentTaskStatus::Idle,
            current_task_elapsed_ms: None,
            last_tool: None,
            configured_workspace: None,
            outage: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopRuntimeControlError {
    NoActiveRuntime,
    NoActiveOutage,
    Runtime(RuntimeFault),
    Workspace(WorkspaceSwitchError),
}

struct ProductionRuntimeOwner {
    active: Option<Box<dyn ExitRuntime + Send>>,
    observed_inactive: DesktopRuntimeSnapshot,
}

impl Default for ProductionRuntimeOwner {
    fn default() -> Self {
        Self {
            active: None,
            observed_inactive: DesktopRuntimeSnapshot::inactive(),
        }
    }
}

impl ProductionRuntimeOwner {
    fn is_active(&self) -> bool {
        self.active.is_some()
    }

    fn activate_boxed(
        &mut self,
        runtime: Box<dyn ExitRuntime + Send>,
    ) -> Result<(), DesktopRuntimeStartError> {
        if self.active.is_some() {
            return Err(DesktopRuntimeStartError::AlreadyRegistered);
        }
        self.active = Some(runtime);
        Ok(())
    }

    fn take_active(&mut self) -> Option<Box<dyn ExitRuntime + Send>> {
        self.active.take()
    }

    fn observe_inactive(&mut self, snapshot: DesktopRuntimeSnapshot) {
        debug_assert!(!snapshot.active);
        self.observed_inactive = snapshot;
    }

    fn snapshot(&self) -> DesktopRuntimeSnapshot {
        self.active
            .as_deref()
            .map(ExitRuntime::runtime_snapshot)
            .unwrap_or_else(|| self.observed_inactive.clone())
    }

    fn task_aggregate_snapshot(&self) -> TaskAggregate {
        self.active
            .as_deref()
            .map(ExitRuntime::task_aggregate_snapshot)
            .unwrap_or_else(TaskAggregate::idle)
    }
}

impl ExitRuntime for ProductionRuntimeOwner {

    fn stop_runtime(&mut self) -> Result<(), DesktopExitError> {
        match self.active.as_deref_mut() {
            Some(runtime) => runtime.stop_runtime(),
            None => Ok(()),
        }
    }

}

impl<D> ExitRuntime for RuntimeOrchestrator<D>
where
    D: RuntimeDriver,
    RuntimeOrchestrator<D>: Send,
{
    fn stop_runtime(&mut self) -> Result<(), DesktopExitError> {
        RuntimeOrchestrator::stop(self).map_err(|_| DesktopExitError::Runtime)
    }

    fn runtime_snapshot(&self) -> DesktopRuntimeSnapshot {
        let timing = self.current_task_timing();
        DesktopRuntimeSnapshot {
            active: true,
            state: self.state().clone(),
            current_task: timing.status,
            current_task_elapsed_ms: timing.elapsed_ms,
            last_tool: timing.last_tool,
            configured_workspace: self.configured_workspace().map(Path::to_path_buf),
            outage: self.active_outage().map(|outage| DesktopOutageSnapshot {
                generation: outage.id.get(),
                request_id: outage.request_id.clone(),
                component: outage.component,
                fault: outage.fault.clone(),
                user_attention_required: outage.user_attention_emitted(),
            }),
        }
    }

    fn task_aggregate_snapshot(&self) -> TaskAggregate {
        self.task_aggregate()
    }

    fn switch_workspace(&mut self, candidate: &Path) -> Result<(), DesktopRuntimeControlError> {
        RuntimeOrchestrator::switch_workspace_to(self, candidate)
            .map_err(DesktopRuntimeControlError::Workspace)
    }

    fn manual_retry(&mut self) -> Result<RecoveryOutcome, DesktopRuntimeControlError> {
        let outage = self
            .active_outage()
            .cloned()
            .ok_or(DesktopRuntimeControlError::NoActiveOutage)?;
        let mut controller = RecoveryController::new(SystemRecoveryClock::default());
        Ok(controller.manual_retry(
            self,
            RuntimeOutage::classify(outage.component, outage.fault),
        ))
    }
}

impl<D, C> ExitRuntime for AutoRecoveryRuntime<D, C>
where
    D: RuntimeDriver,
    C: RecoveryClock + Send,
    AutoRecoveryRuntime<D, C>: Send,
{

    fn stop_runtime(&mut self) -> Result<(), DesktopExitError> {
        self.orchestrator_mut()
            .stop()
            .map_err(|_| DesktopExitError::Runtime)
    }

    fn runtime_snapshot(&self) -> DesktopRuntimeSnapshot {
        let runtime = self.runtime();
        let timing = runtime.current_task_timing();
        DesktopRuntimeSnapshot {
            active: true,
            state: runtime.state().clone(),
            current_task: timing.status,
            current_task_elapsed_ms: timing.elapsed_ms,
            last_tool: timing.last_tool,
            configured_workspace: runtime.configured_workspace().map(Path::to_path_buf),
            outage: runtime.active_outage().map(|outage| DesktopOutageSnapshot {
                generation: outage.id.get(),
                request_id: outage.request_id.clone(),
                component: outage.component,
                fault: outage.fault.clone(),
                user_attention_required: outage.user_attention_emitted(),
            }),
        }
    }

    fn task_aggregate_snapshot(&self) -> TaskAggregate {
        self.runtime().task_aggregate()
    }

    fn switch_workspace(&mut self, candidate: &Path) -> Result<(), DesktopRuntimeControlError> {
        self.switch_workspace_after_control_cancellation(candidate)
            .map_err(DesktopRuntimeControlError::Workspace)
    }

    fn manual_retry(&mut self) -> Result<RecoveryOutcome, DesktopRuntimeControlError> {
        self.manual_retry_current_outage()
            .ok_or(DesktopRuntimeControlError::NoActiveOutage)
    }

    fn monitor_recovery(&mut self) -> Option<RecoveryOutcome> {
        self.monitor_once()
    }

    fn monitor_recovery_with_observer(
        &mut self,
        observer: &mut dyn FnMut(RecoveryAttemptEvent),
    ) -> Option<RecoveryOutcome> {
        self.monitor_once_with_observer(observer)
    }
}

pub trait PrivilegeExit {
    fn close_gate_and_stop_broker(&self) -> Result<(), DesktopExitError>;
}

impl PrivilegeExit for PrivilegeController {
    fn close_gate_and_stop_broker(&self) -> Result<(), DesktopExitError> {
        self.disable().map_err(|_| DesktopExitError::Privilege)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShutdownReport {
    pub privilege_stop_failed: bool,
    pub lower_runtime_stop_failed: bool,
}

pub fn shutdown_in_security_order<R, P>(
    mut runtime: Option<&mut R>,
    privilege: &P,
) -> ShutdownReport
where
    R: ExitRuntime + ?Sized,
    P: PrivilegeExit + ?Sized,
{
    let mut report = ShutdownReport::default();
    report.privilege_stop_failed = privilege.close_gate_and_stop_broker().is_err();
    if let Some(runtime) = runtime.as_mut() {
        report.lower_runtime_stop_failed = (**runtime).stop_runtime().is_err();
    }
    report
}

pub struct DesktopLifecycle {
    privilege: PrivilegeController,
    desired: DesiredStateOwner,
    runtime_operation: Arc<Mutex<()>>,
    runtime: Arc<Mutex<ProductionRuntimeOwner>>,
    recovery_cancellation: RecoveryCancellation,
    runtime_control_generation: Arc<AtomicU64>,
    snapshot_owner: ControlPlaneSnapshotOwner,
    update_checker: UpdateChecker,
    #[cfg(windows)]
    foreground_start_pending: Arc<Mutex<Option<ProductionRuntimeConfig>>>,
    close_window_continue_running: Arc<AtomicBool>,
    watchdog_shutdown: Mutex<Option<mpsc::Sender<()>>>,
    watchdog_thread: Mutex<Option<JoinHandle<()>>>,
}

pub(crate) const IDLE_WATCHDOG_INTERVAL: Duration = Duration::from_secs(2);
pub(crate) const ACTIVE_WATCHDOG_INTERVAL: Duration = Duration::from_millis(500);

impl std::fmt::Debug for DesktopLifecycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopLifecycle")
            .field("privilege", &self.privilege)
            .field("production_runtime_active", &self.runtime_snapshot().active)
            .finish()
    }
}

impl DesktopLifecycle {
    pub fn new(privilege: PrivilegeController) -> Self {
        let desired = DesiredStateOwner::default();
        let runtime_operation = Arc::new(Mutex::new(()));
        let runtime = Arc::new(Mutex::new(ProductionRuntimeOwner::default()));
        let recovery_cancellation = RecoveryCancellation::default();
        let runtime_control_generation = Arc::new(AtomicU64::new(0));
        let snapshot_owner = ControlPlaneSnapshotOwner::default();
        let update_owner = UpdateStateOwner::default();
        let update_snapshot_owner = snapshot_owner.clone();
        update_owner
            .bind_publisher(Arc::new(move |state| {
                update_snapshot_owner.publish_update(ProjectionSection::ready(state));
            }))
            .expect("update snapshot publisher must have one binding");
        let update_checker = UpdateChecker::production(update_owner);
        #[cfg(windows)]
        let foreground_start_pending = Arc::new(Mutex::new(None));
        let close_window_continue_running = Arc::new(AtomicBool::new(true));
        let monitor_operation = Arc::clone(&runtime_operation);
        let monitor_runtime = Arc::clone(&runtime);
        let monitor_control_plane = snapshot_owner.clone();
        let monitor_desired = desired.clone();
        let monitor_privilege = privilege.clone();
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let watchdog_thread = thread::Builder::new()
            .name("webridge-runtime-watchdog".into())
            .spawn(move || {
                loop {
                    let has_active_runtime = monitor_runtime
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .active
                        .is_some();
                    let wait_interval = if has_active_runtime {
                        ACTIVE_WATCHDOG_INTERVAL
                    } else {
                        IDLE_WATCHDOG_INTERVAL
                    };
                    match shutdown_rx.recv_timeout(wait_interval) {
                        Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    let _operation = match monitor_operation.try_lock() {
                        Ok(operation) => operation,
                        Err(TryLockError::WouldBlock) => continue,
                        Err(TryLockError::Poisoned(error)) => error.into_inner(),
                    };
                    let mut owner = monitor_runtime
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(runtime) = owner.active.as_deref_mut() {
                        let mut recovery_observer = |event| record_recovery_attempt_event(&event);
                        let _ = runtime.monitor_recovery_with_observer(&mut recovery_observer);
                    }
                    let snapshot = owner.snapshot();
                    let activity = owner.task_aggregate_snapshot();
                    drop(owner);
                    record_desktop_runtime_events(&snapshot, &monitor_privilege);
                    publish_control_plane_observation(
                        &monitor_control_plane,
                        &monitor_desired,
                        &monitor_privilege,
                        snapshot,
                        Some(activity),
                    );
                }
            })
            .expect("runtime watchdog thread must start");
        let lifecycle = Self {
            privilege,
            desired,
            runtime_operation,
            runtime,
            recovery_cancellation,
            runtime_control_generation,
            snapshot_owner,
            update_checker,
            #[cfg(windows)]
            foreground_start_pending,
            close_window_continue_running,
            watchdog_shutdown: Mutex::new(Some(shutdown_tx)),
            watchdog_thread: Mutex::new(Some(watchdog_thread)),
        };
        lifecycle.publish_current_observation();
        lifecycle
    }

    pub fn privilege(&self) -> &PrivilegeController {
        &self.privilege
    }

    pub fn update_lifecycle(&self) -> UpdateLifecycle {
        self.update_checker.owner().snapshot()
    }

    pub fn update_repository(&self) -> Option<GitHubRepository> {
        self.update_checker.owner().repository()
    }

    pub fn start_update_check(&self, trigger: UpdateCheckTrigger) -> Result<(), UpdateStartError> {
        self.update_checker.start(trigger)
    }

    pub fn desired_state(&self) -> DesiredStateOwner {
        self.desired.clone()
    }

    pub fn replace_desired_state(&self, state: DesiredState) {
        let before = self.desired.snapshot().revision;
        let after = self.desired.replace(state);
        if after != before {
            self.publish_current_observation();
        }
    }

    pub fn set_desired_permission(&self, permission: PermissionMode) {
        let before = self.desired.snapshot().revision;
        let after = self.desired.set_permission(permission);
        if after != before {
            self.publish_current_observation();
        }
    }

    pub fn set_desired_workspace(&self, workspace: Option<DesiredWorkspace>) {
        let before = self.desired.snapshot().revision;
        let after = self.desired.set_workspace(workspace);
        if after != before {
            self.publish_current_observation();
        }
    }

    pub fn set_desired_services(&self, services: ServiceIntent) {
        let before = self.desired.snapshot().revision;
        let after = self.desired.set_services(services);
        if after != before {
            self.publish_current_observation();
        }
    }


    pub fn mark_connection_credentials_changed(&self) {
        let before = self.desired.snapshot().revision;
        let after = self.desired.mark_credentials_changed();
        if after != before {
            self.publish_current_observation();
        }
    }

    pub fn convergence_snapshot(&self) -> ConvergenceSnapshot {
        let runtime = self.runtime_snapshot();
        ConvergenceSnapshot::derive(
            self.desired.snapshot(),
            ObservedState {
                broker: self.privilege.state(),
                runtime: runtime.state,
                workspace: runtime.configured_workspace,
            },
        )
    }

    pub fn reconciliation_plan(&self) -> ReconcilePlan {
        Reconciler::plan(&self.convergence_snapshot())
    }

    pub fn reconcile_permission_from_explicit_action(
        &self,
        broker_executable: &Path,
    ) -> Result<(), PrivilegeFault> {
        let result = match self.reconciliation_plan().permission {
            crate::control_plane::convergence::PermissionReconcileAction::RequestAuthorization => {
                self.privilege
                    .enable_from_explicit_user_action(broker_executable)
                    .map(|_| ())
            }
            crate::control_plane::convergence::PermissionReconcileAction::DisableBroker => {
                self.privilege.disable()
            }
            crate::control_plane::convergence::PermissionReconcileAction::None => Ok(()),
        };
        self.publish_current_observation();
        result
    }

    pub fn reconcile_permission_downgrade(&self) -> Result<(), PrivilegeFault> {
        debug_assert_ne!(
            self.desired.snapshot().state.permission,
            PermissionMode::Elevated
        );
        let result = self.privilege.disable();
        self.publish_current_observation();
        result
    }

    pub fn reconcile_permission_from_elevated_startup(
        &self,
        broker_executable: &Path,
    ) -> Result<bool, PrivilegeFault> {
        let activated = if matches!(
            self.reconciliation_plan().permission,
            crate::control_plane::convergence::PermissionReconcileAction::RequestAuthorization
        ) {
            self.privilege
                .enable_from_elevated_startup(broker_executable)?
                .is_some()
        } else {
            false
        };
        self.publish_current_observation();
        Ok(activated)
    }

    #[cfg(windows)]
    pub fn reconcile_runtime_from_desired_state<E>(
        &self,
        runtime_config: impl FnOnce() -> Result<ProductionRuntimeConfig, E>,
    ) -> Result<(), DesktopRuntimeReconcileError<E>> {
        match self.reconciliation_plan().runtime {
            RuntimeReconcileAction::None => Ok(()),
            RuntimeReconcileAction::Start => self
                .start_production_runtime(
                    runtime_config().map_err(DesktopRuntimeReconcileError::Configuration)?,
                )
                .map_err(DesktopRuntimeReconcileError::Start),
            RuntimeReconcileAction::Stop => self
                .stop_runtime_for_control_plane()
                .map_err(DesktopRuntimeReconcileError::Control),
            RuntimeReconcileAction::ApplyWorkspace(path) => self
                .switch_runtime_workspace(&path)
                .map_err(DesktopRuntimeReconcileError::Control),
            RuntimeReconcileAction::RestartConnection => self
                .backend_handle()
                .restart_production_runtime(
                    runtime_config().map_err(DesktopRuntimeReconcileError::Configuration)?,
                )
                .map_err(DesktopRuntimeReconcileError::Control),
            RuntimeReconcileAction::WaitForObservation => {
                Err(DesktopRuntimeReconcileError::WaitingForObservation)
            }
        }
    }

    pub fn publish_settings_snapshot(
        &self,
        settings: SettingsProjection,
        error: Option<OperationError>,
    ) -> ControlPlaneSnapshot {
        self.snapshot_owner
            .update(|previous| settings_snapshot_draft(previous, settings, error))
    }

    pub fn publish_settings_fault(&self, error: OperationError) -> ControlPlaneSnapshot {
        self.snapshot_owner.update(|previous| {
            let settings = previous.settings.value().cloned().unwrap_or_default();
            settings_snapshot_draft(previous, settings, Some(error))
        })
    }

    pub fn publish_local_environment_observation(&self, available: bool) -> ControlPlaneSnapshot {
        self.snapshot_owner.update(|previous| SnapshotDraft {
            runtime: previous.runtime.clone().map(|mut runtime| {
                runtime.local_environment_available = Some(available);
                runtime
            }),
            authority: previous.authority.clone(),
            scheduler: previous.scheduler.clone(),
            workspace: previous.workspace.clone(),
            settings: previous.settings.clone(),
            activity: previous.activity.clone(),
            update: previous.update.clone(),
            active_faults: previous.active_faults.clone(),
        })
    }

    pub fn control_plane_snapshot(&self) -> ControlPlaneSnapshot {
        self.snapshot_owner.read()
    }

    pub fn set_close_window_continue_running(&self, enabled: bool) {
        self.close_window_continue_running
            .store(enabled, Ordering::Release);
    }

    pub fn close_window_continue_running(&self) -> bool {
        self.close_window_continue_running.load(Ordering::Acquire)
    }

    #[cfg(windows)]
    pub fn stage_foreground_start(&self, config: ProductionRuntimeConfig) -> bool {
        if self.runtime_snapshot().active {
            return false;
        }
        let mut pending = self
            .foreground_start_pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.is_some() {
            return false;
        }
        *pending = Some(config);
        self.set_desired_services(ServiceIntent::Enabled);
        true
    }

    #[cfg(windows)]
    pub fn foreground_start_is_pending(&self) -> bool {
        self.foreground_start_pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    #[cfg(windows)]
    pub fn start_staged_foreground_after_ui_ready(&self) -> Result<bool, std::io::Error> {
        let config = self
            .foreground_start_pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let Some(config) = config else {
            return Ok(false);
        };
        if self.runtime_snapshot().active {
            return Ok(false);
        }
        self.backend_handle()
            .spawn_start_production_runtime(config)
            .map(|_| true)
    }

    #[cfg(windows)]
    fn clear_staged_foreground_start(&self) {
        self.foreground_start_pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    #[cfg(windows)]
    pub fn start_production_runtime(
        &self,
        config: ProductionRuntimeConfig,
    ) -> Result<(), DesktopRuntimeStartError> {
        self.backend_handle().start_production_runtime(config)
    }

    pub fn shutdown(&self) -> ShutdownReport {
        self.shutdown_with_privilege(&self.privilege)
    }

    pub fn stop_services_for_manual_action(&self) -> ShutdownReport {
        self.set_desired_services(ServiceIntent::Disabled);
        #[cfg(windows)]
        self.clear_staged_foreground_start();
        self.recovery_cancellation.cancel();
        self.runtime_control_generation
            .fetch_add(1, Ordering::AcqRel);
        let _operation = self
            .runtime_operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut active = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_active();
        let report = shutdown_in_security_order(active.as_deref_mut(), &self.privilege);
        self.publish_runtime_observation(DesktopRuntimeSnapshot::inactive());
        report
    }

    pub fn stop_runtime_for_control_plane(&self) -> Result<(), DesktopRuntimeControlError> {
        self.set_desired_services(ServiceIntent::Disabled);
        #[cfg(windows)]
        self.clear_staged_foreground_start();
        self.recovery_cancellation.cancel();
        self.runtime_control_generation
            .fetch_add(1, Ordering::AcqRel);
        let _operation = self
            .runtime_operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut active = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_active();
        let lower = active
            .as_deref_mut()
            .map(ExitRuntime::stop_runtime)
            .unwrap_or(Ok(()));
        self.publish_runtime_observation(DesktopRuntimeSnapshot::inactive());
        if lower.is_err() {
            return Err(DesktopRuntimeControlError::Runtime(RuntimeFault::Unknown));
        }
        Ok(())
    }

    pub fn task_aggregate_snapshot(&self) -> Option<TaskAggregate> {
        match self.runtime.try_lock() {
            Ok(owner) => Some(owner.task_aggregate_snapshot()),
            Err(TryLockError::Poisoned(error)) => {
                Some(error.into_inner().task_aggregate_snapshot())
            }
            Err(TryLockError::WouldBlock) => None,
        }
    }

    pub fn runtime_snapshot(&self) -> DesktopRuntimeSnapshot {
        self.runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot()
    }

    pub fn wait_projection_change_after(&self, since: u64) -> u64 {
        let snapshot = self.snapshot_owner.read();
        let activity_active = snapshot.activity.value().is_some_and(|activity| {
            activity.foreground_task.is_some() || activity.detached_execution.is_some()
        });
        let last_tool_age_ms = snapshot
            .runtime
            .value()
            .and_then(|runtime| runtime.last_tool.as_ref())
            .map(|last| last.age_ms);
        let timeout = next_projection_display_wait(activity_active, last_tool_age_ms);
        self.snapshot_owner.wait_after(since, timeout)
    }

    pub fn switch_runtime_workspace(
        &self,
        candidate: &Path,
    ) -> Result<(), DesktopRuntimeControlError> {
        self.recovery_cancellation.cancel();
        let _operation = self
            .runtime_operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut owner = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = owner
            .active
            .as_deref_mut()
            .ok_or(DesktopRuntimeControlError::NoActiveRuntime)?
            .switch_workspace(candidate);
        let snapshot = owner.snapshot();
        drop(owner);
        self.publish_runtime_observation(snapshot);
        result
    }

    pub fn manual_retry_after_attention(
        &self,
    ) -> Result<RecoveryOutcome, DesktopRuntimeControlError> {
        self.recovery_cancellation.cancel();
        let _operation = self
            .runtime_operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut owner = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = owner
            .active
            .as_deref_mut()
            .ok_or(DesktopRuntimeControlError::NoActiveRuntime)?
            .manual_retry();
        let snapshot = owner.snapshot();
        drop(owner);
        self.publish_runtime_observation(snapshot);
        result
    }

    fn shutdown_with_privilege<P>(&self, privilege: &P) -> ShutdownReport
    where
        P: PrivilegeExit + ?Sized,
    {
        #[cfg(windows)]
        self.clear_staged_foreground_start();
        self.recovery_cancellation.cancel();
        self.runtime_control_generation
            .fetch_add(1, Ordering::AcqRel);
        let _operation = self
            .runtime_operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut active = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_active();
        let report = shutdown_in_security_order(active.as_deref_mut(), privilege);
        self.publish_runtime_observation(DesktopRuntimeSnapshot::inactive());
        report
    }

    #[cfg(test)]
    fn install_runtime_for_test<R>(&self, runtime: R) -> Result<(), DesktopRuntimeStartError>
    where
        R: ExitRuntime + Send + 'static,
    {
        self.recovery_cancellation.cancel();
        let _operation = self
            .runtime_operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut owner = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        owner.activate_boxed(Box::new(runtime))?;
        let snapshot = owner.snapshot();
        drop(owner);
        self.publish_runtime_observation(snapshot);
        Ok(())
    }

    #[cfg(test)]
    fn shutdown_with_privilege_for_test<P>(&self, privilege: &P) -> ShutdownReport
    where
        P: PrivilegeExit + ?Sized,
    {
        self.shutdown_with_privilege(privilege)
    }


}


#[cfg(test)]
mod tests {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/integration/background/background.rs"
    ));
}
