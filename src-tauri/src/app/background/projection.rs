use super::*;

pub(super) fn next_projection_display_wait(activity_active: bool, last_tool_age_ms: Option<u64>) -> Duration {
    if activity_active {
        return Duration::from_millis(500);
    }
    let Some(age) = last_tool_age_ms else {
        return Duration::from_secs(30);
    };
    let wait_ms = if age < 60_000 {
        1_000 - age % 1_000
    } else if age < 3_600_000 {
        60_000 - age % 60_000
    } else if age < 86_400_000 {
        86_400_000 - age
    } else {
        86_400_000 - age % 86_400_000
    };
    Duration::from_millis(wait_ms.max(1))
}

pub(super) fn publish_control_plane_observation(
    owner: &ControlPlaneSnapshotOwner,
    desired: &DesiredStateOwner,
    privilege: &PrivilegeController,
    runtime: DesktopRuntimeSnapshot,
    activity: Option<TaskAggregate>,
) -> ControlPlaneSnapshot {
    let broker = privilege.state();
    let convergence = ConvergenceSnapshot::derive(
        desired.snapshot(),
        ObservedState {
            broker: broker.clone(),
            runtime: runtime.state.clone(),
            workspace: runtime.configured_workspace.clone(),
        },
    );
    owner.update(|previous| {
        let runtime_value = RuntimeProjection {
            active: runtime.active,
            state: runtime.state.clone(),
            local_environment_available: previous
                .runtime
                .value()
                .and_then(|runtime| runtime.local_environment_available),
            current_task_elapsed_ms: runtime.current_task_elapsed_ms,
            last_tool: runtime.last_tool.as_ref().map(|tool| LastToolProjection {
                kind: tool.kind,
                summary: tool.summary.as_deref().map(str::to_owned),
                age_ms: tool.age_ms,
            }),
            outage: runtime.outage.as_ref().map(|outage| OutageProjection {
                generation: outage.generation,
                operation_id: outage.request_id.clone(),
                component: outage.component,
                fault: outage.fault.clone(),
                user_attention_required: outage.user_attention_required,
            }),
        };
        let runtime_section = ProjectionSection::ready(runtime_value);
        let authority = ProjectionSection::ready(AuthorityProjection {
            desired: convergence.effective.authority.configured,
            effective: convergence.effective.authority.execution,
            broker: broker.clone(),
            structured_paths: convergence.effective.authority.structured_paths,
            reconciliation: convergence.effective.authority.reconciliation,
        });
        let workspace = ProjectionSection::ready(WorkspaceProjection {
            desired_id: convergence
                .desired
                .workspace
                .as_ref()
                .and_then(|workspace| workspace.id.as_ref())
                .map(|id| id.as_str().to_owned()),
            desired_path: convergence
                .desired
                .workspace
                .as_ref()
                .map(|workspace| workspace.execution_path.to_string_lossy().into_owned()),
            observed_path: convergence
                .observed
                .workspace
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            effective: match convergence.effective.workspace {
                EffectiveWorkspaceAuthority::Available(_) => EffectiveAvailability::Available,
                EffectiveWorkspaceAuthority::Unavailable(_) => EffectiveAvailability::Unavailable,
            },
        });
        let mut active_faults = previous
            .active_faults
            .iter()
            .filter(|fault| fault.source == FaultSource::Settings)
            .cloned()
            .collect::<Vec<_>>();
        if let RuntimeState::Faulted(fault) = &runtime.state {
            active_faults.push(persistent_fault(
                previous_fault(previous, "runtime"),
                "runtime",
                FaultSource::Runtime,
                OperationError::new(
                    format!("Runtime.{fault:?}"),
                    ErrorCategory::Unavailable,
                    "Runtime is unavailable",
                    true,
                ),
            ));
        }
        if let PrivilegeState::Faulted(fault) = &broker {
            active_faults.push(persistent_fault(
                previous_fault(previous, "authority"),
                "authority",
                FaultSource::Authority,
                OperationError::new(
                    format!("Authority.{fault:?}"),
                    ErrorCategory::Authorization,
                    "Privilege broker is unavailable",
                    true,
                ),
            ));
        }
        let (scheduler, activity) = match activity {
            Some(activity) => (
                ProjectionSection::ready(activity.scheduler.clone()),
                ProjectionSection::ready(activity),
            ),
            None => (
                ProjectionSection::stale(previous.scheduler.value().cloned()),
                ProjectionSection::stale(previous.activity.value().cloned()),
            ),
        };
        SnapshotDraft {
            runtime: runtime_section,
            authority,
            scheduler,
            workspace,
            settings: previous.settings.clone(),
            activity,
            update: previous.update.clone(),
            active_faults,
        }
    })
}

fn previous_fault(snapshot: &ControlPlaneSnapshot, id: &str) -> Option<PersistentFault> {
    snapshot
        .active_faults
        .iter()
        .find(|fault| fault.id == id)
        .cloned()
}

fn persistent_fault(
    previous: Option<PersistentFault>,
    id: &str,
    source: FaultSource,
    error: OperationError,
) -> PersistentFault {
    let now = now_unix_ms();
    PersistentFault {
        id: id.to_owned(),
        source,
        error,
        first_seen_at_ms: previous.map_or(now, |fault| fault.first_seen_at_ms),
        last_seen_at_ms: now,
    }
}

pub(super) fn settings_snapshot_draft(
    previous: &ControlPlaneSnapshot,
    settings: SettingsProjection,
    error: Option<OperationError>,
) -> SnapshotDraft {
    let mut active_faults = previous
        .active_faults
        .iter()
        .filter(|fault| fault.source != FaultSource::Settings)
        .cloned()
        .collect::<Vec<_>>();
    let settings = match error {
        Some(error) => {
            active_faults.push(persistent_fault(
                previous_fault(previous, "settings"),
                "settings",
                FaultSource::Settings,
                error,
            ));
            ProjectionSection::faulted(Some(settings))
        }
        None => ProjectionSection::ready(settings),
    };
    SnapshotDraft {
        runtime: previous.runtime.clone(),
        authority: previous.authority.clone(),
        scheduler: previous.scheduler.clone(),
        workspace: previous.workspace.clone(),
        settings,
        activity: previous.activity.clone(),
        update: previous.update.clone(),
        active_faults,
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

impl DesktopLifecycle {
    pub(crate) fn publish_current_observation(&self) -> ControlPlaneSnapshot {
        let owner = match self.runtime.try_lock() {
            Ok(owner) => owner,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => return self.snapshot_owner.mark_observation_stale(),
        };
        let runtime = owner.snapshot();
        let activity = owner.task_aggregate_snapshot();
        drop(owner);
        publish_control_plane_observation(
            &self.snapshot_owner,
            &self.desired,
            &self.privilege,
            runtime,
            Some(activity),
        )
    }
}
