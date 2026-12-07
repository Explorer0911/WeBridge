use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MainProjection {
    authority_status: &'static str,
    runtime_status: &'static str,
    settings_status: &'static str,
    workspace_status: &'static str,
    activity_status: &'static str,
    update_status: &'static str,
    permission: Option<&'static str>,
    effective_permission: Option<&'static str>,
    permission_reconciliation: Option<&'static str>,
    path_authority: Option<&'static str>,
    privilege: Option<&'static str>,
    local_environment_service: Option<&'static str>,
    coding_service: Option<&'static str>,
    onboarding_ready: Option<bool>,
    workspace: Option<UiWorkspaceProjection>,
    projects: Option<Vec<ProjectProjection>>,
    current_task: Option<TaskProjection>,
    current_activity: Option<CurrentActivityProjection>,
    last_activity: Option<LastActivityProjection>,
    projection_revision: u64,
    runtime_key_saved: Option<bool>,
    auto_start: Option<bool>,
    close_window_continue_running: Option<bool>,
    reconnect: Option<ReconnectProjection>,
    update: Option<UpdateProjection>,
    active_faults: Vec<UiFaultProjection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiWorkspaceProjection {
    desired_path: Option<String>,
    observed_path: Option<String>,
    effective: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProjection {
    state: &'static str,
    current_version: String,
    latest_version: Option<String>,
    release_url: Option<String>,
    operation_id: Option<String>,
    attempt: Option<u8>,
    retryable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenReleaseProjection {
    pub(super) release_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiFaultProjection {
    code: String,
    category: &'static str,
    message: String,
    retryable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectProjection {
    id: String,
    path: String,
    active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskProjection {
    kind: &'static str,
    summary: Option<String>,
    state: &'static str,
    elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CurrentActivityProjection {
    kind: &'static str,
    state: &'static str,
    summary: Option<String>,
    elapsed_ms: Option<u64>,
    step: Option<String>,
    progress_current: Option<u64>,
    progress_total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct LastActivityProjection {
    kind: &'static str,
    summary: Option<String>,
    outcome: &'static str,
    completed_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ReconnectProjection {
    generation: u64,
}

pub(super) fn get_main_projection_blocking(lifecycle: &DesktopLifecycle) -> UiResult<MainProjection> {
    let control_plane = lifecycle.control_plane_snapshot();
    let runtime = ready_section_value(&control_plane.runtime);
    let authority = ready_section_value(&control_plane.authority);
    let settings = ready_section_value(&control_plane.settings);
    let workspace = ready_section_value(&control_plane.workspace);
    let task_aggregate = ready_section_value(&control_plane.activity);
    let projects = settings.map(|settings| {
        settings
            .projects
            .iter()
            .map(|project| ProjectProjection {
                id: project.id.clone(),
                path: project
                    .accessible_path
                    .clone()
                    .unwrap_or_else(|| "项目已无法访问".to_string()),
                active: project.active,
            })
            .collect::<Vec<_>>()
    });
    let workspace_projection = workspace.map(|workspace| UiWorkspaceProjection {
        desired_path: workspace.desired_path.clone(),
        observed_path: workspace.observed_path.clone(),
        effective: effective_availability_code(workspace.effective),
    });
    let runtime_state = runtime.map(|runtime| &runtime.state);
    let coding_service = runtime_state.map(service_code);
    let reconnect = runtime
        .and_then(|runtime| runtime.outage.as_ref())
        .and_then(|outage| {
            outage
                .user_attention_required
                .then_some(ReconnectProjection {
                    generation: outage.generation,
                })
        });
    Ok(MainProjection {
        authority_status: projection_section_code(&control_plane.authority),
        runtime_status: projection_section_code(&control_plane.runtime),
        settings_status: projection_section_code(&control_plane.settings),
        workspace_status: projection_section_code(&control_plane.workspace),
        activity_status: projection_section_code(&control_plane.activity),
        update_status: projection_section_code(&control_plane.update),
        permission: authority.map(|authority| permission_code(authority.desired)),
        effective_permission: authority.map(|authority| permission_code(authority.effective)),
        permission_reconciliation: authority
            .map(|authority| authority_reconciliation_code(authority.reconciliation)),
        path_authority: authority.map(|authority| match authority.structured_paths {
            StructuredPathAuthority::ActiveWorkspace => "workspace",
            StructuredPathAuthority::AdministratorBroker => "administrator",
        }),
        privilege: authority.map(|authority| privilege_code(&authority.broker)),
        local_environment_service: runtime_state.map(local_environment_service_code),
        coding_service,
        onboarding_ready: runtime.map(|_| control_plane.onboarding_readiness().all_ready()),
        workspace: workspace_projection,
        projects,
        current_task: task_aggregate.and_then(|aggregate| {
            task_projection_from_aggregate(
                aggregate,
                runtime.and_then(|runtime| runtime.current_task_elapsed_ms),
            )
        }),
        current_activity: task_aggregate.and_then(current_activity_projection),
        last_activity: task_aggregate.and_then(last_activity_projection),
        projection_revision: control_plane.revision,
        runtime_key_saved: settings.map(|settings| settings.runtime_key_saved),
        auto_start: settings.map(|settings| settings.auto_start),
        close_window_continue_running: settings
            .map(|settings| settings.close_window_continue_running),
        reconnect,
        update: ready_section_value(&control_plane.update)
            .map(|update| update_projection(Some(update))),
        active_faults: ui_faults(&control_plane),
    })
}

fn effective_availability_code(availability: EffectiveAvailability) -> &'static str {
    match availability {
        EffectiveAvailability::Available => "available",
        EffectiveAvailability::Disabled => "disabled",
        EffectiveAvailability::Reconciling => "reconciling",
        EffectiveAvailability::Unavailable => "unavailable",
    }
}

fn projection_section_code<T>(section: &ProjectionSection<T>) -> &'static str {
    match section.availability() {
        ProjectionAvailability::Ready if !section.is_stale() && section.value().is_some() => {
            "ready"
        }
        ProjectionAvailability::Fault => "fault",
        ProjectionAvailability::TemporarilyUnavailable if section.is_stale() => "stale",
        ProjectionAvailability::Ready | ProjectionAvailability::TemporarilyUnavailable => {
            "unavailable"
        }
    }
}

fn ready_section_value<T>(section: &ProjectionSection<T>) -> Option<&T> {
    section.ready_value()
}

fn permission_code(value: PermissionMode) -> &'static str {
    match value {
        PermissionMode::Edit => "edit",
        PermissionMode::Full => "full",
        PermissionMode::Elevated => "admin",
    }
}
fn privilege_code(value: &PrivilegeState) -> &'static str {
    match value {
        PrivilegeState::Disabled => "off",
        PrivilegeState::Requested => "requested",
        PrivilegeState::AwaitingUac => "awaiting",
        PrivilegeState::Active { .. } => "active",
        PrivilegeState::Faulted(_) => "fault",
    }
}

fn authority_reconciliation_code(value: AuthorityReconciliation) -> &'static str {
    match value {
        AuthorityReconciliation::Converged => "converged",
        AuthorityReconciliation::AuthorizationRequired => "authorization_required",
        AuthorityReconciliation::AwaitingAuthorization => "awaiting_authorization",
        AuthorityReconciliation::BrokerUnavailable => "broker_unavailable",
        AuthorityReconciliation::DisablePending => "disable_pending",
    }
}
fn service_code(state: &RuntimeState) -> &'static str {
    match state {
        RuntimeState::Stopped => "off",
        RuntimeState::StartingMcp
        | RuntimeState::WaitingMcpReady
        | RuntimeState::StartingPolicyEnforcement
        | RuntimeState::WaitingPolicyReady => "starting",
        RuntimeState::Ready => "online",
        RuntimeState::Recovering { .. } => "recovering",
        RuntimeState::SwitchingWorkspace { .. } => "recovering",
        RuntimeState::Faulted(_) => "fault",
    }
}
fn local_environment_service_code(state: &RuntimeState) -> &'static str {
    match state {
        RuntimeState::Stopped => "off",
        RuntimeState::StartingMcp | RuntimeState::WaitingMcpReady => "starting",
        RuntimeState::StartingPolicyEnforcement
        | RuntimeState::WaitingPolicyReady
        | RuntimeState::Ready => "online",
        RuntimeState::Recovering { component, .. } => match component {
            RuntimeComponent::CodingRuntime => "recovering",
            RuntimeComponent::PolicyEnforcement => "online",
        },
        RuntimeState::SwitchingWorkspace { .. } => "recovering",
        RuntimeState::Faulted(_) => "fault",
    }
}
fn current_activity_projection(aggregate: &TaskAggregate) -> Option<CurrentActivityProjection> {
    if let Some(task) = aggregate.foreground_task.as_ref() {
        return Some(CurrentActivityProjection {
            kind: task_kind_code(task.kind),
            state: match task.lifecycle {
                LifecycleState::Queued => "waiting",
                LifecycleState::Running => "running",
                LifecycleState::Terminal(_) => return None,
            },
            summary: task.summary.as_deref().map(str::to_owned),
            elapsed_ms: Some(now_unix_ms().saturating_sub(task.created_at_ms)),
            step: None,
            progress_current: None,
            progress_total: None,
        });
    }
    aggregate.detached_execution.as_ref().and_then(|execution| {
        matches!(execution.state, ExecutionState::Running).then_some(CurrentActivityProjection {
            kind: "command",
            state: "running",
            summary: None,
            elapsed_ms: Some(now_unix_ms().saturating_sub(execution.started_at_ms)),
            step: None,
            progress_current: None,
            progress_total: None,
        })
    })
}

fn last_activity_projection(aggregate: &TaskAggregate) -> Option<LastActivityProjection> {
    let task = aggregate.last_task.as_ref().and_then(|task| {
        let LifecycleState::Terminal(outcome) = task.lifecycle else {
            return None;
        };
        Some(LastActivityProjection {
            kind: task_kind_code(task.kind),
            summary: task.summary.as_deref().map(str::to_owned),
            outcome: terminal_outcome_code(outcome),
            completed_at_ms: task.updated_at_ms,
        })
    });
    let execution = aggregate.last_execution.as_ref().and_then(|execution| {
        let ExecutionState::Terminal(terminal) = &execution.state else {
            return None;
        };
        Some(LastActivityProjection {
            kind: "command",
            summary: aggregate
                .last_task
                .as_ref()
                .filter(|task| task.id == execution.task_id)
                .and_then(|task| task.summary.as_deref())
                .map(str::to_owned),
            outcome: terminal_outcome_code(terminal.outcome),
            completed_at_ms: terminal.completed_at_ms,
        })
    });
    match (task, execution) {
        (Some(task), Some(execution)) if execution.completed_at_ms >= task.completed_at_ms => {
            Some(execution)
        }
        (Some(task), _) => Some(task),
        (None, execution) => execution,
    }
}

fn task_projection_from_aggregate(
    aggregate: &TaskAggregate,
    elapsed_ms: Option<u64>,
) -> Option<TaskProjection> {
    if let Some(task) = aggregate.foreground_task.as_ref() {
        return Some(TaskProjection {
            kind: task_kind_code(task.kind),
            summary: task.summary.as_deref().map(str::to_owned),
            state: match task.lifecycle {
                LifecycleState::Queued => "waiting",
                LifecycleState::Running => "running",
                LifecycleState::Terminal(TerminalOutcome::Blocked) => "blocked",
                LifecycleState::Terminal(TerminalOutcome::Cancelled) => "cancelled",
                LifecycleState::Terminal(_) => "failed",
            },
            elapsed_ms,
        });
    }
    aggregate.detached_execution.as_ref().and_then(|execution| {
        matches!(execution.state, ExecutionState::Running).then_some(TaskProjection {
            kind: "command",
            summary: None,
            state: "running",
            elapsed_ms: Some(now_unix_ms().saturating_sub(execution.started_at_ms)),
        })
    })
}

fn terminal_outcome_code(outcome: TerminalOutcome) -> &'static str {
    match outcome {
        TerminalOutcome::Completed => "completed",
        TerminalOutcome::Failed => "failed",
        TerminalOutcome::Blocked => "blocked",
        TerminalOutcome::Cancelled => "cancelled",
        TerminalOutcome::TimedOut => "timed_out",
        TerminalOutcome::Lost => "lost",
    }
}

fn ui_faults(snapshot: &ControlPlaneSnapshot) -> Vec<UiFaultProjection> {
    snapshot
        .active_faults
        .iter()
        .map(|fault| UiFaultProjection {
            code: fault.error.code.clone(),
            category: match fault.error.category {
                crate::domain::ErrorCategory::Validation => "validation",
                crate::domain::ErrorCategory::Authorization => "authorization",
                crate::domain::ErrorCategory::Capacity => "capacity",
                crate::domain::ErrorCategory::Conflict => "conflict",
                crate::domain::ErrorCategory::Timeout => "timeout",
                crate::domain::ErrorCategory::Unavailable => "unavailable",
                crate::domain::ErrorCategory::Internal => "internal",
            },
            message: fault.error.message.clone(),
            retryable: fault.error.retryable,
        })
        .collect()
}

pub(super) fn update_projection(state: Option<&UpdateLifecycle>) -> UpdateProjection {
    let Some(state) = state else {
        return UpdateProjection {
            state: "source_unavailable",
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            latest_version: None,
            release_url: None,
            operation_id: None,
            attempt: None,
            retryable: false,
        };
    };
    match state {
        UpdateLifecycle::SourceUnavailable {
            current_version, ..
        } => UpdateProjection {
            state: "source_unavailable",
            current_version: current_version.to_string(),
            latest_version: None,
            release_url: None,
            operation_id: None,
            attempt: None,
            retryable: false,
        },
        UpdateLifecycle::Idle {
            current_version,
            releases_url,
        } => UpdateProjection {
            state: "idle",
            current_version: current_version.to_string(),
            latest_version: None,
            release_url: Some(releases_url.clone()),
            operation_id: None,
            attempt: None,
            retryable: true,
        },
        UpdateLifecycle::Checking {
            current_version,
            releases_url,
            operation_id,
            attempt,
            ..
        } => UpdateProjection {
            state: "checking",
            current_version: current_version.to_string(),
            latest_version: None,
            release_url: Some(releases_url.clone()),
            operation_id: Some(operation_id.clone()),
            attempt: Some(*attempt),
            retryable: false,
        },
        UpdateLifecycle::Current {
            current_version,
            releases_url,
            operation_id,
            ..
        } => UpdateProjection {
            state: "current",
            current_version: current_version.to_string(),
            latest_version: None,
            release_url: Some(releases_url.clone()),
            operation_id: Some(operation_id.clone()),
            attempt: None,
            retryable: true,
        },
        UpdateLifecycle::Available {
            current_version,
            latest_version,
            release_url,
            operation_id,
            ..
        } => UpdateProjection {
            state: "available",
            current_version: current_version.to_string(),
            latest_version: Some(latest_version.to_string()),
            release_url: Some(release_url.clone()),
            operation_id: Some(operation_id.clone()),
            attempt: None,
            retryable: true,
        },
        UpdateLifecycle::Failed {
            current_version,
            releases_url,
            operation_id,
            attempts,
            error,
            ..
        } => UpdateProjection {
            state: "failed",
            current_version: current_version.to_string(),
            latest_version: None,
            release_url: Some(releases_url.clone()),
            operation_id: Some(operation_id.clone()),
            attempt: Some(*attempts),
            retryable: error.retryable,
        },
    }
}

pub(super) fn release_projection(
    repository: &crate::domain::GitHubRepository,
    lifecycle: &UpdateLifecycle,
) -> UiResult<OpenReleaseProjection> {
    let release_url = lifecycle
        .release_url()
        .map(str::to_owned)
        .unwrap_or_else(|| repository.releases_url());
    if !repository.owns_release_url(&release_url) {
        return Err(UiError::from(OperationError::new(
            "Update.ReleaseLinkDenied",
            ErrorCategory::Authorization,
            "发布页面不属于当前构建的 GitHub 仓库",
            false,
        )));
    }
    Ok(OpenReleaseProjection { release_url })
}

pub(super) fn update_start_error(error: UpdateStartError) -> UiError {
    let operation = match error {
        UpdateStartError::SourceUnavailable => OperationError::new(
            "Update.SourceUnavailable",
            ErrorCategory::Unavailable,
            "当前构建未包含 GitHub 发布源",
            false,
        ),
        UpdateStartError::AlreadyChecking => OperationError::new(
            "Update.AlreadyChecking",
            ErrorCategory::Conflict,
            "更新检查正在进行",
            false,
        ),
        UpdateStartError::ThreadSpawnFailed => OperationError::new(
            "Update.StartFailed",
            ErrorCategory::Unavailable,
            "无法启动更新检查",
            true,
        ),
    };
    UiError::from(operation)
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

#[cfg(test)]
fn task_projection(status: &CurrentTaskStatus, elapsed_ms: Option<u64>) -> Option<TaskProjection> {
    let CurrentTaskStatus::Active(task) = status else {
        return None;
    };
    Some(TaskProjection {
        kind: task_kind_code(task.kind),
        summary: task.summary.as_deref().map(str::to_owned),
        state: task_state_code(task.state),
        elapsed_ms,
    })
}
fn task_kind_code(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::ReadFile => "read",
        TaskKind::SearchCode => "search",
        TaskKind::ModifyFile => "modify",
        TaskKind::ExecuteCommand => "command",
        TaskKind::GitOperation => "git",
        TaskKind::Build => "build",
        TaskKind::Test => "test",
        TaskKind::ElevatedOperation => "admin",
        TaskKind::Other => "other",
    }
}
#[cfg(test)]
fn task_state_code(state: TaskExecutionState) -> &'static str {
    match state {
        TaskExecutionState::Idle => "idle",
        TaskExecutionState::Running => "running",
        TaskExecutionState::AwaitingAuthorization => "waiting",
        TaskExecutionState::Blocked => "blocked",
        TaskExecutionState::Failed => "failed",
        TaskExecutionState::Cancelled => "cancelled",
    }
}

#[cfg(test)]
mod tests {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/unit/ui/backend_projection.rs"
    ));
}
