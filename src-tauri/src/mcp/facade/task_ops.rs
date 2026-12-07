use std::collections::HashMap;
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::control_plane::command_control::COMMAND_CONTROL_UPSTREAM_HEADROOM_MS;
use crate::control_plane::execution_registry::{ExecutionRegistry, ExecutionRegistryError};
use crate::domain::{
    AdoptionToken, ExecutionId, ExecutionTerminal, McpSessionId, PublicSessionId,
    RuntimeCommandHandle, TaskId, TerminalOutcome,
};
use crate::execution::output_handles::{OutputHandleRegistry, OutputOwner};

use super::errors::{FacadeError, FacadeErrorCode};
use super::{
    command_state_internal_error, invalid_argument, runtime_capability_mismatch,
    session_unavailable, stable_success,
};

pub(super) fn next_public_handle(prefix: &str) -> String {
    crate::security::random_prefixed_id(&format!("{prefix}-"))
}

fn unix_time_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

const MAX_PENDING_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_STDERR_PROTOCOL_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
pub(super) struct PublicCommandSession {
    pub(super) execution_id: ExecutionId,
    pub(super) started_at: Instant,
    pub(super) pending_output: String,
    pub(super) pending_output_truncated: bool,
    pub(super) stderr_protocol_buffer: String,
}

#[derive(Debug, Default)]
pub(super) struct PublicCommandSessions {
    pub(super) sessions: HashMap<String, PublicCommandSession>,
    pub(super) outputs: OutputHandleRegistry,
}

#[derive(Debug)]
pub(super) struct StartedPublicCommand {
    pub(super) public_session_id: String,
    pub(super) adoption_token: AdoptionToken,
}

impl PublicCommandSessions {
    pub(super) fn start_session(
        &mut self,
        executions: &ExecutionRegistry,
        owner_task_id: Option<String>,
        owner_session: Option<McpSessionId>,
    ) -> Result<StartedPublicCommand, FacadeError> {
        let public = next_public_handle("lb-session");
        let task_id = TaskId::new(owner_task_id.unwrap_or_else(|| next_public_handle("lb-task")));
        let started = executions
            .start_owned(task_id, PublicSessionId::new(public.clone()), owner_session)
            .map_err(normalize_execution_registry_error)?;
        self.sessions.insert(
            public.clone(),
            PublicCommandSession {
                execution_id: started.execution_id,
                started_at: Instant::now(),
                pending_output: String::new(),
                pending_output_truncated: false,
                stderr_protocol_buffer: String::new(),
            },
        );
        Ok(StartedPublicCommand {
            public_session_id: public,
            adoption_token: started.adoption_token,
        })
    }

    pub(super) fn bind_private_session(
        &self,
        executions: &ExecutionRegistry,
        public_session_id: &str,
        private_session_id: &str,
    ) -> Result<(), FacadeError> {
        let execution_id = self
            .sessions
            .get(public_session_id)
            .map(|session| session.execution_id.clone())
            .ok_or_else(session_unavailable)?;
        executions
            .bind_runtime_handle(
                &execution_id,
                RuntimeCommandHandle::new(private_session_id.to_string()),
            )
            .map_err(normalize_execution_registry_error)
    }

    pub(super) fn public_output_for_private(
        &mut self,
        private_output_ref: &str,
        owner_public_session_id: &str,
        stream: &str,
    ) -> String {
        self.outputs
            .public_for_private(private_output_ref, owner_public_session_id, stream)
    }

    pub(super) fn retain_local_output(
        &mut self,
        owner_session: McpSessionId,
        stream: &str,
        content: String,
    ) -> String {
        self.outputs.retain_local(owner_session, stream, content)
    }

    pub(super) fn reap_expired_mappings(&mut self, executions: &ExecutionRegistry) {
        let expired_sessions = self
            .sessions
            .keys()
            .filter(|public| {
                executions
                    .execution_for_public_session(&PublicSessionId::new((*public).clone()))
                    .is_none()
            })
            .cloned()
            .collect::<Vec<_>>();
        for public in &expired_sessions {
            self.sessions.remove(public);
        }
        self.outputs.reap_owned_by(&expired_sessions);
    }

    pub(super) fn stable_metadata(
        &self,
        executions: &ExecutionRegistry,
        public_session_id: &str,
    ) -> Option<(String, String, u64)> {
        let session = self.sessions.get(public_session_id)?;
        let execution =
            executions.execution_for_public_session(&PublicSessionId::new(public_session_id))?;
        Some((
            execution.task_id.to_string(),
            execution.id.to_string(),
            session
                .started_at
                .elapsed()
                .as_millis()
                .min(u128::from(u64::MAX)) as u64,
        ))
    }

    pub(super) fn private_session(
        &self,
        executions: &ExecutionRegistry,
        public_session_id: &str,
    ) -> Option<String> {
        self.sessions.get(public_session_id)?;
        executions
            .execution_for_public_session(&PublicSessionId::new(public_session_id))
            .and_then(|execution| execution.runtime_handle)
            .map(|handle| handle.as_str().to_string())
    }

    pub(super) fn private_output(&self, public_output_ref: &str) -> Option<String> {
        self.outputs.private(public_output_ref)
    }

    pub(super) fn local_output(&self, public_output_ref: &str) -> Option<(String, String)> {
        self.outputs.local(public_output_ref)
    }

    pub(super) fn output_stream(&self, public_output_ref: &str) -> Option<String> {
        self.outputs.stream(public_output_ref)
    }

    pub(super) fn output_owned_by(
        &self,
        public_output_ref: &str,
        owner: &McpSessionId,
        executions: &ExecutionRegistry,
    ) -> bool {
        match self.outputs.owner(public_output_ref) {
            Some(OutputOwner::McpSession(output_owner)) => &output_owner == owner,
            Some(OutputOwner::PublicSession(public_session)) => executions
                .execution_for_public_session(&PublicSessionId::new(public_session))
                .is_some_and(|execution| execution.owner_session.as_ref() == Some(owner)),
            None => false,
        }
    }

    pub(super) fn output_refs_by_stream(&self, output_refs: &[String]) -> Map<String, Value> {
        output_refs
            .iter()
            .filter_map(|output_ref| {
                self.output_stream(output_ref)
                    .map(|stream| (stream, Value::String(output_ref.clone())))
            })
            .collect()
    }

    pub(super) fn mark_terminal(
        &mut self,
        public_session_id: &str,
        result: Value,
        executions: &ExecutionRegistry,
    ) -> Result<(), FacadeError> {
        let execution_id = self
            .sessions
            .get(public_session_id)
            .ok_or_else(session_unavailable)?
            .execution_id
            .clone();
        let public_session = PublicSessionId::new(public_session_id);
        let mut terminal = execution_terminal_from_result(&result);
        if let Some(signal) = executions.cancellation_signal(&public_session) {
            terminal.outcome = TerminalOutcome::Cancelled;
            terminal.signal = terminal.signal.or(Some(signal));
            terminal.error_code = Some("ProcessCancelled".to_string());
        }
        match executions.finish(&execution_id, terminal) {
            Ok(()) => {}
            Err(ExecutionRegistryError::AlreadyTerminal { .. }) => return Ok(()),
            Err(error) => return Err(normalize_execution_registry_error(error)),
        }
        Ok(())
    }

    pub(super) fn mark_error_terminal(
        &mut self,
        public_session_id: &str,
        error: &FacadeError,
        executions: &ExecutionRegistry,
    ) -> Result<(), FacadeError> {
        self.mark_terminal(public_session_id, error.to_mcp_result(), executions)
    }

    pub(super) fn append_pending(&mut self, public_session_id: &str, output: &str) {
        if output.is_empty() {
            return;
        }
        if let Some(session) = self.sessions.get_mut(public_session_id) {
            session.pending_output.push_str(output);
            session.pending_output_truncated |=
                trim_utf8_front(&mut session.pending_output, MAX_PENDING_OUTPUT_BYTES);
        }
    }

    pub(super) fn take_pending(&mut self, public_session_id: &str) -> String {
        let Some(session) = self.sessions.get_mut(public_session_id) else {
            return String::new();
        };
        let mut output = std::mem::take(&mut session.pending_output);
        if std::mem::take(&mut session.pending_output_truncated) {
            output.insert_str(0, "[earlier command output truncated]\n");
        }
        output
    }

    pub(super) fn terminal_with_pending(&mut self, public_session_id: &str, terminal: Value) -> Value {
        let pending = self.take_pending(public_session_id);
        command_result_with_output(terminal, pending)
    }

    pub(super) fn running_with_pending(&mut self, public_session_id: &str) -> Option<Value> {
        let pending = self.take_pending(public_session_id);
        (!pending.is_empty()).then(|| {
            stable_success(
                json!({
                    "status":"running",
                    "session_id":public_session_id,
                    "output":pending
                }),
                "Command running",
            )
        })
    }

    pub(super) fn filter_private_stderr(&mut self, public_session_id: &str, stderr: &str) -> String {
        if stderr.is_empty() {
            return String::new();
        }
        let Some(session) = self.sessions.get_mut(public_session_id) else {
            return public_command_stderr(stderr);
        };
        session.stderr_protocol_buffer.push_str(stderr);
        if trim_utf8_front(
            &mut session.stderr_protocol_buffer,
            MAX_STDERR_PROTOCOL_BYTES,
        ) {
            let retained = std::mem::take(&mut session.stderr_protocol_buffer);
            return format!(
                "[stderr protocol fragment truncated]\n{}",
                public_command_stderr(&retained)
            );
        }
        drain_public_stderr_protocol_buffer(&mut session.stderr_protocol_buffer)
    }

    pub(super) fn mark_all_running_lost(&mut self, executions: &ExecutionRegistry) -> Result<(), FacadeError> {
        let running = self
            .sessions
            .iter()
            .filter(|(public, _)| {
                executions
                    .execution_for_public_session(&PublicSessionId::new((*public).clone()))
                    .is_some_and(|execution| !execution.state.is_terminal())
            })
            .map(|(public, _)| public.clone())
            .collect::<Vec<_>>();
        for public in running {
            self.mark_terminal(&public, session_unavailable().to_mcp_result(), executions)?;
        }
        Ok(())
    }

    pub(super) fn running_sessions(&self, executions: &ExecutionRegistry) -> Vec<(String, String)> {
        self.sessions
            .iter()
            .filter(|(public, _)| {
                executions
                    .execution_for_public_session(&PublicSessionId::new((*public).clone()))
                    .is_some_and(|execution| !execution.state.is_terminal())
            })
            .filter_map(|(public, _)| {
                executions
                    .execution_for_public_session(&PublicSessionId::new(public))
                    .and_then(|execution| execution.runtime_handle)
                    .map(|handle| (public.clone(), handle.as_str().to_string()))
            })
            .collect()
    }

    pub(super) fn has_running_session(&self, executions: &ExecutionRegistry) -> bool {
        !executions.running().is_empty()
    }
}

pub(super) fn primary_output_stream<'a>(structured: &'a Map<String, Value>, output_ref: &str) -> &'a str {
    // The private primary handle may select stderr. Its stream ownership must
    // not depend on whether this response or the terminal observer arrives first.
    structured
        .get("output_refs")
        .and_then(Value::as_object)
        .and_then(|refs| {
            ["stdout", "stderr"]
                .into_iter()
                .find(|stream| refs.get(*stream).and_then(Value::as_str) == Some(output_ref))
        })
        .or_else(|| structured.get("output_stream").and_then(Value::as_str))
        .unwrap_or("stdout")
}

pub(super) fn public_local_output_page(
    output_ref: &str,
    stream: &str,
    content: &str,
    requested_offset: u64,
    limit: u64,
) -> Result<Value, FacadeError> {
    let total = content.len() as u64;
    let start = requested_offset.min(total) as usize;
    if !content.is_char_boundary(start) {
        return Err(invalid_argument());
    }
    let mut end = start
        .saturating_add(limit.min(1_048_576) as usize)
        .min(content.len());
    while end > start && !content.is_char_boundary(end) {
        end -= 1;
    }
    if end == start && start < content.len() {
        end = content[start..]
            .char_indices()
            .nth(1)
            .map(|(index, _)| start + index)
            .unwrap_or(content.len());
    }
    let next_offset = (end < content.len()).then_some(end as u64);
    Ok(stable_success(
        json!({
            "output_ref":output_ref,
            "stream":stream,
            "offset":start as u64,
            "requested_offset":requested_offset,
            "limit":limit,
            "next_offset":next_offset,
            "returned_bytes":end - start,
            "total_bytes":total,
            "truncated":next_offset.is_some(),
            "content":&content[start..end]
        }),
        "Command output read",
    ))
}

pub(super) fn public_stderr_page(
    raw: &Value,
    public_output_ref: &str,
    requested_offset: u64,
    limit: u64,
) -> Result<Value, FacadeError> {
    let raw_content = raw
        .pointer("/structuredContent/content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let public = public_command_stderr(raw_content);
    let total = public.len() as u64;
    let start = requested_offset.min(total) as usize;
    if !public.is_char_boundary(start) {
        return Err(invalid_argument());
    }
    let mut end = start
        .saturating_add(limit.min(1_048_576) as usize)
        .min(public.len());
    while end > start && !public.is_char_boundary(end) {
        end -= 1;
    }
    if end == start && start < public.len() {
        end = public[start..]
            .char_indices()
            .nth(1)
            .map(|(index, _)| start + index)
            .unwrap_or(public.len());
    }
    let content = &public[start..end];
    let next_offset = (end < public.len()).then_some(end as u64);
    Ok(stable_success(
        json!({
            "output_ref":public_output_ref,
            "stream":"stderr",
            "offset":start as u64,
            "requested_offset":requested_offset,
            "limit":limit,
            "returned_bytes":content.len(),
            "content":content,
            "next_offset":next_offset,
            "total_bytes":total,
            "truncated":next_offset.is_some()
        }),
        "Command output read",
    ))
}

pub(super) fn command_summary(status: &str) -> &'static str {
    match status {
        "running" => "Command running",
        "completed" => "Command completed",
        "failed" => "Command failed",
        "cancelled" => "Command cancelled",
        "timed_out" => "Command timed out",
        _ => "Command lost",
    }
}

pub(super) fn command_public_status(
    private_status: &str,
    exit_code: Option<i64>,
    timed_out: bool,
) -> &'static str {
    if timed_out || private_status == "timeout" {
        "timed_out"
    } else if matches!(private_status, "terminated" | "killed" | "cancelled") {
        "cancelled"
    } else if matches!(private_status, "terminating" | "running") {
        "running"
    } else if exit_code.is_some_and(|code| code != 0) {
        "failed"
    } else {
        "completed"
    }
}

pub(super) fn execution_terminal_from_result(result: &Value) -> ExecutionTerminal {
    let data = result
        .pointer("/structuredContent/data")
        .and_then(Value::as_object);
    let mut error_code = result
        .pointer("/structuredContent/error/code")
        .and_then(Value::as_str)
        .map(str::to_string);
    let status = match data
        .and_then(|value| value.get("status"))
        .and_then(Value::as_str)
    {
        Some("completed") => TerminalOutcome::Completed,
        Some("timed_out") => TerminalOutcome::TimedOut,
        Some("cancelled") => TerminalOutcome::Cancelled,
        Some("failed") => TerminalOutcome::Failed,
        _ => match error_code.as_deref() {
            Some("ProcessTimedOut") => TerminalOutcome::TimedOut,
            Some("ProcessCancelled") => TerminalOutcome::Cancelled,
            Some(
                "SessionUnavailable"
                | "RuntimeUnavailable"
                | "RuntimeProtocolMismatch"
                | "RuntimeCapabilityMismatch",
            ) => TerminalOutcome::Lost,
            _ => TerminalOutcome::Failed,
        },
    };
    if error_code.is_none() {
        error_code = match status {
            TerminalOutcome::Completed => None,
            TerminalOutcome::Cancelled => Some("ProcessCancelled".to_string()),
            TerminalOutcome::TimedOut => Some("ProcessTimedOut".to_string()),
            TerminalOutcome::Lost => Some("SessionUnavailable".to_string()),
            TerminalOutcome::Failed | TerminalOutcome::Blocked => Some("ProcessFailed".to_string()),
        };
    }
    let mut output_refs = Vec::new();
    if let Some(value) = data
        .and_then(|value| value.get("output_ref"))
        .and_then(Value::as_str)
    {
        output_refs.push(value.to_string());
    }
    if let Some(values) = data
        .and_then(|value| value.get("output_refs"))
        .and_then(Value::as_object)
    {
        for stream in ["stdout", "stderr"] {
            if let Some(value) = values.get(stream).and_then(Value::as_str) {
                if !output_refs.iter().any(|existing| existing == value) {
                    output_refs.push(value.to_string());
                }
            }
        }
    }
    ExecutionTerminal {
        outcome: status,
        exit_code: data
            .and_then(|value| value.get("exit_code"))
            .and_then(Value::as_i64),
        signal: data
            .and_then(|value| value.get("signal"))
            .and_then(Value::as_str)
            .map(str::to_string),
        output_refs,
        error_code,
        completed_at_ms: unix_time_ms(),
    }
}

pub(super) fn normalize_execution_registry_error(error: ExecutionRegistryError) -> FacadeError {
    match error {
        ExecutionRegistryError::CapacityExceeded => FacadeError::new(
            FacadeErrorCode::QueueCapacityExceeded,
            "执行容量已满，请等待已有命令结束后重试",
            true,
        ),
        ExecutionRegistryError::OwnerConflict { .. }
        | ExecutionRegistryError::NotOrphaned(_)
        | ExecutionRegistryError::AdoptionDenied => FacadeError::new(
            FacadeErrorCode::TaskNotOwned,
            "execution ownership transfer requires an orphaned resource and a valid credential",
            false,
        ),
        _ => command_state_internal_error(),
    }
}

pub(super) fn command_transport_timeout(wait_ms: u64) -> std::time::Duration {
    std::time::Duration::from_millis(wait_ms.min(30_000).saturating_add(3_000))
}

pub(super) fn command_control_transport_timeout(wait_ms: u64) -> std::time::Duration {
    std::time::Duration::from_millis(
        wait_ms
            .min(30_000)
            .saturating_add(COMMAND_CONTROL_UPSTREAM_HEADROOM_MS),
    )
}

pub(super) fn validate_private_command_result_semantics(
    raw: &Value,
    running_required: bool,
) -> Result<(String, String), FacadeError> {
    let structured = raw
        .get("structuredContent")
        .and_then(Value::as_object)
        .ok_or_else(runtime_capability_mismatch)?;
    let session_id = structured
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(runtime_capability_mismatch)?;
    let status = structured
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(runtime_capability_mismatch)?;
    if running_required && status != "running" {
        return Err(runtime_capability_mismatch());
    }
    if !matches!(
        status,
        "running" | "exited" | "terminated" | "killed" | "terminating" | "timeout"
    ) {
        return Err(runtime_capability_mismatch());
    }
    for key in ["stdout", "stderr"] {
        if !structured.get(key).is_some_and(Value::is_string) {
            return Err(runtime_capability_mismatch());
        }
    }
    for key in ["timed_out", "truncated"] {
        if !structured.get(key).is_some_and(Value::is_boolean) {
            return Err(runtime_capability_mismatch());
        }
    }
    if !structured
        .get("exit_code")
        .is_some_and(|value| value.is_null() || value.is_i64() || value.is_u64())
    {
        return Err(runtime_capability_mismatch());
    }
    let output_ref = structured
        .get("output_ref")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(runtime_capability_mismatch)?;
    let refs = structured
        .get("output_refs")
        .and_then(Value::as_object)
        .ok_or_else(runtime_capability_mismatch)?;
    let stdout_ref = refs
        .get("stdout")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(runtime_capability_mismatch)?;
    if refs
        .get("stderr")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .is_none()
        || output_ref.is_empty()
    {
        return Err(runtime_capability_mismatch());
    }
    Ok((session_id.to_string(), stdout_ref.to_string()))
}

pub(super) fn validate_private_read_output_semantics(raw: &Value) -> Result<(), FacadeError> {
    let structured = raw
        .get("structuredContent")
        .and_then(Value::as_object)
        .ok_or_else(runtime_capability_mismatch)?;
    for key in ["output_ref", "stream", "content"] {
        if !structured.get(key).is_some_and(Value::is_string) {
            return Err(runtime_capability_mismatch());
        }
    }
    for key in ["offset", "requested_offset", "limit"] {
        if !structured
            .get(key)
            .is_some_and(|value| value.is_u64() || value.is_i64())
        {
            return Err(runtime_capability_mismatch());
        }
    }
    if !structured
        .get("next_offset")
        .is_some_and(|value| value.is_null() || value.is_u64() || value.is_i64())
        || !structured.get("truncated").is_some_and(Value::is_boolean)
    {
        return Err(runtime_capability_mismatch());
    }
    Ok(())
}

pub(super) fn command_result_with_output(mut result: Value, output: String) -> Value {
    if let Some(data) = result
        .get_mut("structuredContent")
        .and_then(|value| value.get_mut("data"))
        .and_then(Value::as_object_mut)
    {
        data.insert("output".into(), Value::String(output));
    }
    result
}

pub(super) fn command_result_prepend_output(result: Value, prefix: String) -> Value {
    if prefix.is_empty() {
        return result;
    }
    let suffix = result
        .pointer("/structuredContent/data/output")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    command_result_with_output(result, format!("{prefix}{suffix}"))
}

pub(super) fn strip_private_powershell_prologue(value: &str) -> String {
    let contains_private_prologue = value.contains("PSModuleAutoLoadingPreference")
        || value.contains("Microsoft.PowerShell.Management.psd1")
        || value.contains("System.Text.UTF8Encoding")
        || value.contains("[Console]::OutputEncoding");
    if !contains_private_prologue {
        return value.to_string();
    }
    const END: &str = "$OutputEncoding=[Console]::OutputEncoding;";
    let Some(end) = find_ignoring_line_breaks(value, END) else {
        return String::new();
    };
    value[end..].trim_start_matches(['\r', '\n']).to_string()
}

pub(super) fn find_ignoring_line_breaks(value: &str, needle: &str) -> Option<usize> {
    let expected = needle.as_bytes();
    let mut matched = 0usize;
    for (index, ch) in value.char_indices() {
        if matches!(ch, '\r' | '\n') {
            continue;
        }
        if ch.is_ascii() && expected.get(matched).copied() == Some(ch as u8) {
            matched += 1;
            if matched == expected.len() {
                return Some(index + ch.len_utf8());
            }
        } else {
            matched = usize::from(ch.is_ascii() && expected.first().copied() == Some(ch as u8));
        }
    }
    None
}

pub(super) fn drain_public_stderr_protocol_buffer(buffer: &mut String) -> String {
    let mut visible = String::new();
    loop {
        if buffer.is_empty() {
            break;
        }

        if let Some(start) = clixml_envelope_start(buffer) {
            if start > 0 {
                visible.push_str(&buffer[..start]);
                buffer.drain(..start);
                continue;
            }
            let lower = buffer.to_ascii_lowercase();
            let Some(end_start) = lower.find("</objs>") else {
                break;
            };
            let end = end_start + "</objs>".len();
            let envelope = buffer[..end].to_string();
            visible.push_str(&public_command_stderr(&envelope));
            buffer.drain(..end);
            continue;
        }

        if looks_like_clixml_protocol(buffer) {
            let fragment = std::mem::take(buffer);
            visible.push_str(&public_command_stderr(&fragment));
            break;
        }

        let hold = clixml_marker_prefix_suffix_len(buffer);
        if hold > 0 {
            let emit = buffer.len() - hold;
            visible.push_str(&buffer[..emit]);
            buffer.drain(..emit);
            break;
        }

        visible.push_str(buffer);
        buffer.clear();
        break;
    }
    visible
}

pub(super) fn trim_utf8_front(value: &mut String, max_bytes: usize) -> bool {
    if value.len() <= max_bytes {
        return false;
    }
    let mut start = value.len().saturating_sub(max_bytes);
    while !value.is_char_boundary(start) {
        start += 1;
    }
    value.drain(..start);
    true
}

pub(super) fn clixml_envelope_start(value: &str) -> Option<usize> {
    let lower = value.to_ascii_lowercase();
    [lower.find("#< clixml"), lower.find("<objs")]
        .into_iter()
        .flatten()
        .min()
}

pub(super) fn clixml_marker_prefix_suffix_len(value: &str) -> usize {
    let lower = value.to_ascii_lowercase();
    ["#< clixml", "<objs"]
        .into_iter()
        .map(|marker| {
            (1..marker.len())
                .rev()
                .find(|length| lower.ends_with(&marker[..*length]))
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0)
}

pub(super) fn looks_like_clixml_protocol(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("#< clixml")
        || lower.contains("<objs")
        || lower.contains("</objs>")
        || lower.contains("<obj")
        || lower.contains("</obj>")
        || lower.contains("<ms")
        || lower.contains("</ms>")
        || lower.contains("s=\"progress\"")
        || lower.contains("s=\"error\"")
}

pub(super) fn extract_clixml_error_strings(stderr: &str) -> String {
    let mut values = Vec::new();
    let lower = stderr.to_ascii_lowercase();
    let mut cursor = 0usize;
    while cursor < lower.len() {
        let Some(relative_start) = lower[cursor..].find("<s") else {
            break;
        };
        let start = cursor + relative_start;
        let Some(relative_open_end) = lower[start..].find('>') else {
            break;
        };
        let open_end = start + relative_open_end;
        let open = &lower[start..=open_end];
        let Some(relative_close) = lower[open_end + 1..].find("</s>") else {
            break;
        };
        let close = open_end + 1 + relative_close;
        if open == "<s>" || open.contains("s=\"error\"") {
            let decoded = decode_clixml_text(&stderr[open_end + 1..close]);
            if !decoded.trim().is_empty() {
                values.push(decoded);
            }
        }
        cursor = close + "</s>".len();
    }
    values.concat()
}

pub(super) fn decode_clixml_text(value: &str) -> String {
    let xml = value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    decode_clixml_utf16_escapes(&xml)
}

pub(super) fn decode_clixml_utf16_escapes(value: &str) -> String {
    fn escaped_unit(value: &str, index: usize) -> Option<u16> {
        let token = value.get(index..index + 7)?;
        (token.starts_with("_x") && token.ends_with('_'))
            .then(|| u16::from_str_radix(&token[2..6], 16).ok())
            .flatten()
    }

    let mut decoded = String::with_capacity(value.len());
    let mut index = 0usize;
    while index < value.len() {
        if let Some(unit) = escaped_unit(value, index) {
            if (0xD800..=0xDBFF).contains(&unit) {
                if let Some(low) = escaped_unit(value, index + 7) {
                    if (0xDC00..=0xDFFF).contains(&low) {
                        let scalar =
                            0x10000 + (((unit as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                        if let Some(ch) = char::from_u32(scalar) {
                            decoded.push(ch);
                            index += 14;
                            continue;
                        }
                    }
                }
            } else if !(0xDC00..=0xDFFF).contains(&unit) {
                if let Some(ch) = char::from_u32(unit as u32) {
                    decoded.push(ch);
                    index += 7;
                    continue;
                }
            }
        }
        let ch = value[index..].chars().next().expect("valid UTF-8 boundary");
        decoded.push(ch);
        index += ch.len_utf8();
    }
    decoded
}

pub(super) fn public_command_stderr(stderr: &str) -> String {
    if !looks_like_clixml_protocol(stderr) {
        return stderr.to_string();
    }
    let lower = stderr.to_ascii_lowercase();
    if !lower.contains("s=\"error\"") {
        return String::new();
    }
    strip_private_powershell_prologue(&extract_clixml_error_strings(stderr))
}
