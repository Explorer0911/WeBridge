use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::control_plane::execution_registry::ExecutionRegistry;
use crate::control_plane::scheduler::Scheduler;
use crate::control_plane::task_registry::TaskRegistry;
use crate::domain::{ExecutionRecord, ExecutionState, LifecycleState, TaskRecord};
use crate::state::{CurrentTaskStatus, TaskExecutionState, TaskKind};

pub(crate) fn task_control_snapshot_with_terminal(
    status: &CurrentTaskStatus,
    _executions: &ExecutionRegistry,
) -> Value {
    let mut data = task_control_snapshot(status);
    if let Some(object) = data.as_object_mut() {
        object.insert("availability".into(), Value::String("stale".into()));
    }
    data
}

pub(crate) fn unix_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

pub(crate) fn workflow_activity_value(workflow: &Value) -> Value {
    json!({
        "task_id":workflow.get("task_id").cloned().unwrap_or(Value::Null),
        "kind":"other",
        "state":workflow.get("state").cloned().unwrap_or_else(|| Value::String("waiting".into())),
        "summary":Value::Null,
        "elapsed_ms":Value::Null,
        "step":workflow.get("current_step").cloned().unwrap_or(Value::Null),
        "next_step":workflow.get("next_step").cloned().unwrap_or(Value::Null),
        "progress_current":workflow.get("progress_current").cloned().unwrap_or(Value::Null),
        "progress_total":workflow.get("progress_total").cloned().unwrap_or(Value::Null)
    })
}

pub(crate) fn merge_control_plane_activity(
    mut aggregate: Value,
    tasks: &TaskRegistry,
    executions: &ExecutionRegistry,
    scheduler: &Scheduler,
) -> Value {
    let active_task = tasks.latest_active();
    let running_execution = executions.latest_running();
    let current_workflow = aggregate
        .get("current_workflow")
        .filter(|value| !value.is_null())
        .cloned();
    let current_activity = active_task
        .as_ref()
        .map(registered_task_activity_value)
        .or_else(|| {
            running_execution
                .as_ref()
                .map(running_execution_activity_value)
        })
        .or_else(|| current_workflow.as_ref().map(workflow_activity_value));
    let terminal_execution = executions.latest_terminal();
    let running_task_ids = executions
        .running()
        .into_iter()
        .map(|execution| execution.task_id)
        .collect();
    let terminal_task = tasks.latest_terminal_excluding(&running_task_ids);
    let last_activity =
        latest_registry_activity(terminal_task.as_ref(), terminal_execution.as_ref());

    if let Some(object) = aggregate.as_object_mut() {
        for legacy_projection in [
            "current_workflow",
            "current_command",
            "last_command",
            "last_terminal_command",
            "last_tool",
            "task_id",
            "execution_id",
            "kind",
            "execution_state",
            "summary",
            "current_step",
            "next_step",
        ] {
            object.remove(legacy_projection);
        }
        object.insert(
            "current_activity".into(),
            current_activity.clone().unwrap_or(Value::Null),
        );
        object.insert("last_activity".into(), last_activity.unwrap_or(Value::Null));
        let scheduler = scheduler.snapshot();
        object.insert(
            "scheduler".into(),
            json!({
                "observation_active":scheduler.observation_active,
                "control_active":scheduler.control_active,
                "foreground_work_running":scheduler.work_running,
                "queue_depth":scheduler.work_queued,
                "queue_capacity":scheduler.work_capacity,
                "detached_executions_running":executions.running().len(),
                "rejected_total":scheduler.rejected_total
            }),
        );
        object.insert(
            "state".into(),
            Value::String(
                match current_activity
                    .as_ref()
                    .and_then(|value| value.get("state"))
                    .and_then(Value::as_str)
                {
                    Some("queued" | "waiting") => "waiting",
                    Some(_) => "active",
                    None => "idle",
                }
                .into(),
            ),
        );
    }
    aggregate
}

pub(crate) fn registered_task_activity_value(task: &TaskRecord) -> Value {
    let state = match task.lifecycle {
        LifecycleState::Queued => "queued",
        LifecycleState::Running => "running",
        LifecycleState::Terminal(_) => "terminal",
    };
    json!({
        "task_id":task.id,
        "kind":activity_kind_name(task.kind),
        "state":state,
        "summary":task.summary.as_deref(),
        "elapsed_ms":unix_time_ms().saturating_sub(task.created_at_ms),
        "step":Value::Null,
        "progress_current":Value::Null,
        "progress_total":Value::Null
    })
}

pub(crate) fn running_execution_activity_value(execution: &ExecutionRecord) -> Value {
    json!({
        "task_id":execution.task_id,
        "execution_id":execution.id,
        "kind":"command",
        "state":"running",
        "summary":Value::Null,
        "elapsed_ms":unix_time_ms().saturating_sub(execution.started_at_ms),
        "step":Value::Null,
        "progress_current":Value::Null,
        "progress_total":Value::Null
    })
}

pub(crate) fn latest_registry_activity(
    task: Option<&TaskRecord>,
    execution: Option<&ExecutionRecord>,
) -> Option<Value> {
    let task_at = task.map(|task| task.updated_at_ms).unwrap_or(0);
    let execution_at = execution
        .and_then(|execution| match &execution.state {
            ExecutionState::Terminal(terminal) => Some(terminal.completed_at_ms),
            _ => None,
        })
        .unwrap_or(0);
    if execution_at >= task_at && execution_at > 0 {
        let execution = execution?;
        let ExecutionState::Terminal(terminal) = &execution.state else {
            return None;
        };
        return Some(json!({
            "task_id":execution.task_id,
            "execution_id":execution.id,
            "session_id":execution.public_session_id,
            "kind":"command",
            "summary":Value::Null,
            "outcome":terminal.outcome.as_str(),
            "completed_at_ms":terminal.completed_at_ms,
            "exit_code":terminal.exit_code,
            "signal":terminal.signal,
            "output_refs":terminal.output_refs,
            "error_code":terminal.error_code
        }));
    }
    let task = task?;
    let LifecycleState::Terminal(outcome) = task.lifecycle else {
        return None;
    };
    Some(json!({
        "task_id":task.id,
        "kind":activity_kind_name(task.kind),
        "summary":task.summary.as_deref(),
        "outcome":outcome.as_str(),
        "completed_at_ms":task.updated_at_ms
    }))
}

const fn activity_kind_name(kind: TaskKind) -> &'static str {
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

pub(crate) fn task_control_snapshot(status: &CurrentTaskStatus) -> Value {
    match status {
        CurrentTaskStatus::Idle => json!({"state":"idle"}),
        CurrentTaskStatus::Active(task) => json!({
            "state":"active",
            "execution_state": task_execution_state_name(task.state),
            "kind": task_kind_name(task.kind),
            "summary": task.summary.as_deref()
        }),
    }
}

const fn task_execution_state_name(state: TaskExecutionState) -> &'static str {
    match state {
        TaskExecutionState::Idle => "idle",
        TaskExecutionState::Running => "running",
        TaskExecutionState::AwaitingAuthorization => "awaiting_authorization",
        TaskExecutionState::Blocked => "blocked",
        TaskExecutionState::Failed => "failed",
        TaskExecutionState::Cancelled => "cancelled",
    }
}

const fn task_kind_name(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::ReadFile => "read_file",
        TaskKind::SearchCode => "search_code",
        TaskKind::ModifyFile => "modify_file",
        TaskKind::ExecuteCommand => "execute_command",
        TaskKind::GitOperation => "git_operation",
        TaskKind::Build => "build",
        TaskKind::Test => "test",
        TaskKind::ElevatedOperation => "elevated_operation",
        TaskKind::Other => "other",
    }
}
