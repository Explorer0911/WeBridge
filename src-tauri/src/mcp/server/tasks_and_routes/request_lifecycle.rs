use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::control_plane::request_registry::{
    ActiveRequest, ActiveRequestState, RequestCancellationTarget, RequestRegistry,
};
use crate::control_plane::scheduler::{Scheduler, SchedulerLane};
use crate::control_plane::task_registry::TaskRegistry;
use crate::domain::{
    ErrorCategory, McpSessionId, OperationError, PublicSessionId, RequestKey, RpcRequestId,
    TerminalOutcome,
};
use crate::mcp::facade::{FacadeCallError, FacadeError, FacadeErrorCode, stable_command_error};
use crate::mcp::http::McpCancellationClient;
use crate::privilege::PrivilegedExecution;

static PRIVATE_REQUEST_GENERATION: AtomicU64 = AtomicU64::new(1);

pub(crate) fn request_id(object: &serde_json::Map<String, Value>) -> Value {
    object.get("id").cloned().unwrap_or(Value::Null)
}

pub(crate) fn rpc_request_id_from_json(value: &Value) -> Option<RpcRequestId> {
    match value {
        Value::String(value) => Some(RpcRequestId::String(value.clone())),
        Value::Number(value) => value.as_i64().map(RpcRequestId::Number),
        _ => None,
    }
}

pub(crate) fn rpc_request_id_to_json(value: &RpcRequestId) -> Value {
    match value {
        RpcRequestId::Number(value) => Value::from(*value),
        RpcRequestId::String(value) => Value::String(value.clone()),
    }
}

pub(crate) fn request_key_from_json(session_id: McpSessionId, request_id: &Value) -> Option<RequestKey> {
    rpc_request_id_from_json(request_id).map(|request_id| RequestKey::new(session_id, request_id))
}

pub(crate) fn command_control_public_session(name: &str, arguments: &Value) -> Option<PublicSessionId> {
    if name != "command_control" {
        return None;
    }
    let action = arguments.get("action").and_then(Value::as_str)?;
    if !matches!(action, "adopt" | "poll" | "write" | "kill") {
        return None;
    }
    arguments
        .get("session_id")
        .and_then(Value::as_str)
        .map(PublicSessionId::new)
}

pub(crate) fn is_work_tool(name: &str) -> bool {
    matches!(
        name,
        "agent_workflow"
            | "filesystem"
            | "exec_command"
            | "git_workflow"
            | "document_workflow"
            | "view_image"
            | "elevated_exec"
    )
}

pub(crate) fn scheduler_lane(name: &str, arguments: &Value) -> SchedulerLane {
    match name {
        "workspace_context" => SchedulerLane::Observation,
        "task_control" => match arguments.get("action").and_then(Value::as_str) {
            Some("cancel") => SchedulerLane::Control,
            _ => SchedulerLane::Observation,
        },
        "command_control" => SchedulerLane::Control,
        _ if is_work_tool(name) => SchedulerLane::Work,
        _ => SchedulerLane::Observation,
    }
}

pub(crate) fn task_terminal_outcome(result: &Result<Value, FacadeCallError>) -> TerminalOutcome {
    let Ok(value) = result else {
        return TerminalOutcome::Blocked;
    };
    if value.get("isError").and_then(Value::as_bool) != Some(true) {
        return TerminalOutcome::Completed;
    }
    match value
        .pointer("/structuredContent/error/code")
        .and_then(Value::as_str)
    {
        Some("ProcessCancelled") => TerminalOutcome::Cancelled,
        Some("ProcessTimedOut") => TerminalOutcome::TimedOut,
        Some("SessionUnavailable") => TerminalOutcome::Lost,
        Some("RuntimeUnavailable" | "RuntimeProtocolMismatch" | "RuntimeCapabilityMismatch") => {
            TerminalOutcome::Failed
        }
        Some(
            "WorkspaceDenied"
            | "CapabilityDenied"
            | "PolicyDenied"
            | "ElevationRequired"
            | "ElevatedOperationNotReviewed"
            | "PrivilegedRouteUnavailable",
        ) => TerminalOutcome::Blocked,
        _ => TerminalOutcome::Failed,
    }
}

pub(crate) fn normalize_accepted_request_cancellation(
    tool_name: &str,
    result: Result<Value, FacadeCallError>,
) -> Result<Value, FacadeCallError> {
    if tool_name == "exec_command" {
        let mut data = result
            .as_ref()
            .ok()
            .and_then(|value| value.pointer("/structuredContent/data"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        data.insert("status".into(), Value::String("cancelled".into()));
        return Ok(stable_command_error(
            FacadeErrorCode::ProcessCancelled,
            "Command cancelled",
            data,
        ));
    }
    Ok(
        FacadeError::new(FacadeErrorCode::ProcessCancelled, "Task cancelled", false)
            .to_mcp_result(),
    )
}

pub(crate) fn operation_error_from_facade_result(
    result: &Result<Value, FacadeCallError>,
) -> Option<OperationError> {
    match result {
        Err(FacadeCallError::Denied(_)) => Some(OperationError::new(
            "PolicyDenied",
            ErrorCategory::Authorization,
            "request was denied by policy",
            false,
        )),
        Ok(value) if value.get("isError").and_then(Value::as_bool) == Some(true) => {
            let code = value
                .pointer("/structuredContent/error/code")
                .and_then(Value::as_str)
                .unwrap_or("Internal");
            let retryable = value
                .pointer("/structuredContent/error/retryable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let category = match code {
                "QueueCapacityExceeded" => ErrorCategory::Capacity,
                "WorkspaceDenied"
                | "CapabilityDenied"
                | "PolicyDenied"
                | "ElevationRequired"
                | "ElevatedOperationNotReviewed"
                | "PrivilegedRouteUnavailable" => ErrorCategory::Authorization,
                "ProcessTimedOut" => ErrorCategory::Timeout,
                "RuntimeUnavailable" | "SessionUnavailable" => ErrorCategory::Unavailable,
                "InvalidArgument" => ErrorCategory::Validation,
                "PatchConflict" | "FileChanged" | "AmbiguousMatch" => ErrorCategory::Conflict,
                _ => ErrorCategory::Internal,
            };
            Some(OperationError::new(
                code,
                category,
                "request failed",
                retryable,
            ))
        }
        Ok(_) => None,
    }
}

pub(crate) fn valid_downstream_request_id(request_id: &Value) -> bool {
    rpc_request_id_from_json(request_id).is_some()
}

pub(crate) fn registered_request_for_transport_cancel(
    requests: &RequestRegistry,
    session_id: &McpSessionId,
    request_id: &RpcRequestId,
) -> Option<ActiveRequest> {
    requests.request_cancellation(&RequestKey::new(session_id.clone(), request_id.clone()))
}

pub(crate) fn activate_request_target(
    requests: &RequestRegistry,
    key: &RequestKey,
    target: RequestCancellationTarget,
) -> Result<ActiveRequest, ()> {
    if requests.active(key).is_some() {
        requests.replace_cancellation_target(key, target).ok_or(())
    } else {
        requests.register(key.clone(), target).map_err(|_| ())?;
        requests.active(key).ok_or(())
    }
}

pub(crate) fn spawn_runtime_cancellation_relay(
    key: RequestKey,
    runtime_request_id: RpcRequestId,
    requests: RequestRegistry,
    cancellation: McpCancellationClient,
) -> Result<(), ()> {
    thread::Builder::new()
        .name("webridge-runtime-cancellation-relay".into())
        .spawn(move || {
            for delay_ms in [25, 50, 100, 200, 400, 800, 800, 800] {
                thread::sleep(Duration::from_millis(delay_ms));
                let Some(active) = requests.active(&key) else {
                    break;
                };
                if active.state != ActiveRequestState::CancellationRequested
                    || !matches!(
                        &active.cancellation,
                        RequestCancellationTarget::Runtime(active_runtime_request_id)
                            if active_runtime_request_id == &runtime_request_id
                    )
                {
                    break;
                }
                let _ = cancellation.cancel_request(&rpc_request_id_to_json(&runtime_request_id));
            }
        })
        .map(|_| ())
        .map_err(|_| ())
}

pub(crate) fn next_private_request_id() -> RpcRequestId {
    let generation = PRIVATE_REQUEST_GENERATION.fetch_add(1, Ordering::Relaxed);
    RpcRequestId::String(format!("lb-private-{generation:x}"))
}

pub(crate) fn cancel_registered_request(
    request: &ActiveRequest,
    cancellation: &McpCancellationClient,
    privileged: Option<&Arc<dyn PrivilegedExecution>>,
    scheduler: &Scheduler,
    tasks: &TaskRegistry,
) -> Result<(), ()> {
    match &request.cancellation {
        RequestCancellationTarget::QueuedWork => {
            if let Some(task_id) = scheduler.cancel_queued_request(&request.key) {
                let _ = tasks.finish(&task_id, TerminalOutcome::Cancelled);
            }
            Ok(())
        }
        RequestCancellationTarget::Runtime(request_id) => cancellation
            .cancel_request(&rpc_request_id_to_json(request_id))
            .map_err(|_| ()),
        RequestCancellationTarget::WorkspaceFilesystem(cancellation) => {
            cancellation.cancel();
            Ok(())
        }
        RequestCancellationTarget::PrivilegedFilesystem(broker_request_id) => privileged
            .ok_or(())?
            .cancel_structured_filesystem(broker_request_id.clone())
            .map_err(|_| ()),
        RequestCancellationTarget::PrivilegedExecution(broker_request_id) => privileged
            .ok_or(())?
            .cancel_execute(broker_request_id.clone())
            .map_err(|_| ()),
    }
}
