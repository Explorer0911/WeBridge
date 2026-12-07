use super::*;

pub(super) fn record_desktop_runtime_events(
    snapshot: &DesktopRuntimeSnapshot,
    privilege: &PrivilegeController,
) {
    let outage = snapshot
        .outage
        .as_ref()
        .map(|outage| DiagnosticsOutageInput {
            generation: outage.generation,
            request_id: outage.request_id.clone(),
            component: outage.component,
            fault: outage.fault.clone(),
            user_attention_required: outage.user_attention_required,
        });
    record_runtime_user_events(
        &snapshot.state,
        outage.as_ref(),
        &privilege.refresh_broker_state(),
    );
}

#[derive(Clone)]
pub struct DesktopBackendHandle {
    privilege: PrivilegeController,
    desired: DesiredStateOwner,
    pub(super) runtime_operation: Arc<Mutex<()>>,
    pub(super) runtime: Arc<Mutex<ProductionRuntimeOwner>>,
    recovery_cancellation: RecoveryCancellation,
    pub(super) runtime_control_generation: Arc<AtomicU64>,
    snapshot_owner: ControlPlaneSnapshotOwner,
    #[cfg(windows)]
    foreground_start_pending: Arc<Mutex<Option<ProductionRuntimeConfig>>>,
}

impl DesktopBackendHandle {
    #[cfg(windows)]
    pub fn start_production_runtime(
        &self,
        config: ProductionRuntimeConfig,
    ) -> Result<(), DesktopRuntimeStartError> {
        self.desired.set_services(ServiceIntent::Enabled);
        self.clear_staged_foreground_start();
        self.recovery_cancellation.cancel();
        let generation = self
            .runtime_control_generation
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        let configured_workspace = config.workspace.clone();
        self.publish_starting_if_current(generation, configured_workspace.clone());
        let _operation = self
            .runtime_operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = self.start_production_runtime_locked(config, generation);
        if let Err(DesktopRuntimeStartError::Runtime(error)) = &result {
            self.publish_fault_if_current(generation, configured_workspace, error.fault.clone());
        }
        result
    }

    #[cfg(windows)]
    fn start_production_runtime_locked(
        &self,
        config: ProductionRuntimeConfig,
        generation: u64,
    ) -> Result<(), DesktopRuntimeStartError> {
        if !self.is_current_generation(generation) {
            return Ok(());
        }
        if self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_active()
        {
            return Err(DesktopRuntimeStartError::AlreadyRegistered);
        }
        let snapshot_owner = self.snapshot_owner.clone();
        let wake: CurrentTaskWake = Arc::new(move || {
            snapshot_owner.mark_activity_stale();
        });
        let driver = ProductionRuntimeDriver::new(config, generate_internal_bearer)
            .with_privileged_execution(Arc::new(self.privilege.gateway()))
            .with_task_projection_wake(wake);
        let mut orchestrator = RuntimeOrchestrator::new(driver);
        let backend = self.clone();
        orchestrator
            .start_with_state_projection(move |state| {
                if !backend.is_current_generation(generation) {
                    return;
                }
                let snapshot = DesktopRuntimeSnapshot {
                    active: matches!(state, RuntimeState::Ready),
                    state: state.clone(),
                    current_task: CurrentTaskStatus::Idle,
                    current_task_elapsed_ms: None,
                    last_tool: None,
                    configured_workspace: None,
                    outage: None,
                };
                backend.publish_observation(snapshot, None);
            })
            .map_err(DesktopRuntimeStartError::Runtime)?;
        let runtime = AutoRecoveryRuntime::new_with_cancellation(
            orchestrator,
            SystemRecoveryClock::default(),
            self.recovery_cancellation.clone(),
        );
        self.activate_runtime_if_current_locked(Box::new(runtime), generation)
    }

    pub(super) fn activate_runtime_if_current_locked(
        &self,
        mut runtime: Box<dyn ExitRuntime + Send>,
        generation: u64,
    ) -> Result<(), DesktopRuntimeStartError> {
        if !self.is_current_generation(generation) {
            let _ = runtime.stop_runtime();
            return Ok(());
        }
        let mut owner = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        owner.activate_boxed(runtime)?;
        if !self.is_current_generation(generation) {
            let mut stale = owner.take_active();
            drop(owner);
            if let Some(runtime) = stale.as_deref_mut() {
                let _ = runtime.stop_runtime();
            }
            return Ok(());
        }
        let snapshot = owner.snapshot();
        drop(owner);
        if self.is_current_generation(generation) {
            self.publish_observation(snapshot, None);
        }
        Ok(())
    }

    #[cfg(windows)]
    pub fn restart_production_runtime(
        &self,
        config: ProductionRuntimeConfig,
    ) -> Result<(), DesktopRuntimeControlError> {
        self.desired.set_services(ServiceIntent::Enabled);
        self.clear_staged_foreground_start();
        self.recovery_cancellation.cancel();
        let generation = self
            .runtime_control_generation
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        let configured_workspace = config.workspace.clone();
        self.publish_starting_if_current(generation, configured_workspace.clone());
        let _operation = self
            .runtime_operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.is_current_generation(generation) {
            return Ok(());
        }
        let mut active = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_active();
        if let Some(runtime) = active.as_deref_mut() {
            let lower = runtime.stop_runtime();
            if lower.is_err() {
                self.publish_fault_if_current(
                    generation,
                    configured_workspace,
                    RuntimeFault::Unknown,
                );
                return Err(DesktopRuntimeControlError::Runtime(RuntimeFault::Unknown));
            }
        }
        if !self.is_current_generation(generation) {
            return Ok(());
        }
        match self.start_production_runtime_locked(config, generation) {
            Ok(()) => Ok(()),
            Err(DesktopRuntimeStartError::Runtime(error)) => {
                self.publish_fault_if_current(
                    generation,
                    configured_workspace,
                    error.fault.clone(),
                );
                Err(DesktopRuntimeControlError::Runtime(error.fault))
            }
            Err(DesktopRuntimeStartError::AlreadyRegistered) => {
                Err(DesktopRuntimeControlError::Runtime(RuntimeFault::Unknown))
            }
        }
    }

    #[cfg(windows)]
    pub fn spawn_start_production_runtime(
        &self,
        config: ProductionRuntimeConfig,
    ) -> std::io::Result<JoinHandle<()>> {
        self.desired.set_services(ServiceIntent::Enabled);
        self.clear_staged_foreground_start();
        self.recovery_cancellation.cancel();
        let backend = self.clone();
        let generation = self
            .runtime_control_generation
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        let configured_workspace = config.workspace.clone();
        self.publish_starting_if_current(generation, configured_workspace.clone());
        let spawn = thread::Builder::new()
            .name("webridge-desktop-start".into())
            .spawn(move || {
                let _operation = backend
                    .runtime_operation
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match backend.start_production_runtime_locked(config, generation) {
                    Ok(()) => {}
                    Err(DesktopRuntimeStartError::Runtime(error)) => {
                        backend.publish_fault_if_current(
                            generation,
                            configured_workspace,
                            error.fault,
                        );
                    }
                    Err(DesktopRuntimeStartError::AlreadyRegistered) => {
                        if backend.is_current_generation(generation) {
                            let snapshot = backend
                                .runtime
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .snapshot();
                            backend.publish_observation(snapshot, None);
                        }
                    }
                }
            });
        if spawn.is_err() && self.is_current_generation(generation) {
            let snapshot = DesktopRuntimeSnapshot::inactive();
            self.observe_inactive_and_publish(snapshot, Some(TaskAggregate::idle()));
        }
        spawn
    }

    fn is_current_generation(&self, generation: u64) -> bool {
        self.runtime_control_generation.load(Ordering::Acquire) == generation
    }

    #[cfg(windows)]
    fn clear_staged_foreground_start(&self) {
        self.foreground_start_pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    pub(super) fn publish_starting_if_current(&self, generation: u64, workspace: PathBuf) {
        if !self.is_current_generation(generation) {
            return;
        }
        let snapshot = DesktopRuntimeSnapshot {
            active: false,
            state: RuntimeState::StartingMcp,
            current_task: CurrentTaskStatus::Idle,
            current_task_elapsed_ms: None,
            last_tool: None,
            configured_workspace: Some(workspace),
            outage: None,
        };
        self.observe_inactive_and_publish(snapshot, Some(TaskAggregate::idle()));
    }

    fn publish_fault_if_current(&self, generation: u64, workspace: PathBuf, fault: RuntimeFault) {
        if !self.is_current_generation(generation) {
            return;
        }
        let snapshot = DesktopRuntimeSnapshot {
            active: false,
            state: RuntimeState::Faulted(fault),
            current_task: CurrentTaskStatus::Idle,
            current_task_elapsed_ms: None,
            last_tool: None,
            configured_workspace: Some(workspace),
            outage: None,
        };
        self.observe_inactive_and_publish(snapshot, Some(TaskAggregate::idle()));
    }

    pub fn shutdown(&self) -> ShutdownReport {
        self.desired.set_services(ServiceIntent::Disabled);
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
        let snapshot = DesktopRuntimeSnapshot::inactive();
        self.observe_inactive_and_publish(snapshot, Some(TaskAggregate::idle()));
        report
    }

    fn observe_inactive_and_publish(
        &self,
        runtime: DesktopRuntimeSnapshot,
        activity: Option<TaskAggregate>,
    ) -> ControlPlaneSnapshot {
        self.runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .observe_inactive(runtime.clone());
        self.publish_observation(runtime, activity)
    }

    fn publish_observation(
        &self,
        runtime: DesktopRuntimeSnapshot,
        activity: Option<TaskAggregate>,
    ) -> ControlPlaneSnapshot {
        publish_control_plane_observation(
            &self.snapshot_owner,
            &self.desired,
            &self.privilege,
            runtime,
            activity,
        )
    }

    pub fn spawn_shutdown_then(
        &self,
        after_shutdown: impl FnOnce(ShutdownReport) + Send + 'static,
    ) -> std::io::Result<JoinHandle<()>> {
        let backend = self.clone();
        thread::Builder::new()
            .name("webridge-desktop-shutdown".into())
            .spawn(move || after_shutdown(backend.shutdown()))
    }
}

impl DesktopLifecycle {
    pub fn backend_handle(&self) -> DesktopBackendHandle {
        DesktopBackendHandle {
            privilege: self.privilege.clone(),
            desired: self.desired.clone(),
            runtime_operation: Arc::clone(&self.runtime_operation),
            runtime: Arc::clone(&self.runtime),
            recovery_cancellation: self.recovery_cancellation.clone(),
            runtime_control_generation: Arc::clone(&self.runtime_control_generation),
            snapshot_owner: self.snapshot_owner.clone(),
            #[cfg(windows)]
            foreground_start_pending: Arc::clone(&self.foreground_start_pending),
        }
    }

    pub(super) fn publish_runtime_observation(&self, snapshot: DesktopRuntimeSnapshot) {
        record_desktop_runtime_events(&snapshot, &self.privilege);
        if !snapshot.active {
            self.runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .observe_inactive(snapshot);
        }
        self.publish_current_observation();
    }
}

impl Drop for DesktopLifecycle {
    fn drop(&mut self) {
        if let Some(shutdown) = self
            .watchdog_shutdown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self
            .watchdog_thread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = thread.join();
        }
    }
}

#[cfg(windows)]
fn generate_internal_bearer() -> Result<InternalBearer, RuntimeFault> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let nonce = random_session_nonce().map_err(|_| RuntimeFault::ConfigurationInvalid)?;
    let mut encoded = [0u8; SESSION_NONCE_BYTES * 2];
    for (index, byte) in nonce.as_bytes().iter().copied().enumerate() {
        encoded[index * 2] = HEX[(byte >> 4) as usize];
        encoded[index * 2 + 1] = HEX[(byte & 0x0f) as usize];
    }
    let result = std::str::from_utf8(&encoded)
        .map_err(|_| RuntimeFault::ConfigurationInvalid)
        .and_then(|value| {
            InternalBearer::new(value).map_err(|_| RuntimeFault::ConfigurationInvalid)
        });
    for byte in &mut encoded {
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    result
}
