use super::{
    CodingEditError, CodingEditService, CodingToolsRuntimeError, DiagnosticErrorCode,
    DiagnosticPhase, DocumentError, ErrorDiagnostic, FacadeError, FacadeErrorCode,
    FilesystemCancellation, FilesystemContentSearchOptions, FilesystemError,
    FilesystemSearchOptions, FilesystemService, Map, PathAuthorityError, RuntimeFault,
    STANDARD, SafeTaskSummary, ShellResolveError, ShellSelector, TaskKind, Value,
    WorkspaceResolver, command_state_internal_error, command_task_kind,
    ensure_only_keys, extract_clixml_error_strings, from_canonical_code, json,
    looks_like_clixml_protocol, object_args, optional_bool, optional_choice, optional_u32,
    optional_u64, optional_usize, public_patch_targets_valid, required_string, strip_private_powershell_prologue,
    transport_unavailable, valid_sha256, workspace_relative_path_valid,
};
use super::workspace_git_ops::optional_u64_value;
use base64::Engine as _;

mod filesystem_ops;
pub(crate) use filesystem_ops::{
    FilesystemAction, FilesystemRequest, parse_filesystem_request,
    run_workspace_filesystem_with_authority,
};
#[cfg(test)]
use std::path::Path;

pub(crate) fn public_task_kind(name: &str, arguments: &Value) -> TaskKind {
    match name {
        "elevated_exec" => TaskKind::ElevatedOperation,
        "exec_command" => command_task_kind(
            arguments
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ),
        "agent_workflow" | "command_control" | "task_control" => TaskKind::Other,
        "filesystem" => match arguments.get("action").and_then(Value::as_str) {
            Some("search" | "search_content") => TaskKind::SearchCode,
            Some("write" | "replace" | "patch" | "copy" | "move" | "delete") => {
                TaskKind::ModifyFile
            }
            Some("list" | "stat" | "read" | "hash") => TaskKind::ReadFile,
            _ => TaskKind::Other,
        },
        "git_workflow" => TaskKind::GitOperation,
        "document_workflow" => match arguments.get("action").and_then(Value::as_str) {
            Some("inspect" | "search") => TaskKind::ReadFile,
            Some("create" | "edit" | "convert" | "rebuild") => TaskKind::ModifyFile,
            _ => TaskKind::Other,
        },
        "workspace_context" | "view_image" => TaskKind::ReadFile,
        _ => TaskKind::Other,
    }
}

pub(crate) fn public_safe_summary(name: &str, arguments: &Value) -> SafeTaskSummary {
    let value = match name {
        "exec_command" => arguments.get("command").and_then(Value::as_str),
        "filesystem" => arguments
            .get("path")
            .or_else(|| arguments.get("source"))
            .and_then(Value::as_str),
        "git_workflow" | "document_workflow" | "view_image" => {
            arguments.get("path").and_then(Value::as_str)
        }
        "agent_workflow" => arguments.get("objective").and_then(Value::as_str),
        _ => None,
    };
    value
        .map(SafeTaskSummary::from_untrusted)
        .unwrap_or(SafeTaskSummary::Omitted)
}




pub(super) fn invalid_argument() -> FacadeError {
    FacadeError::new(
        FacadeErrorCode::InvalidArgument,
        "WeBridge 工具参数无效",
        false,
    )
}

pub(super) fn normalize_filesystem_error(error: FilesystemError) -> FacadeError {
    match error {
        FilesystemError::InvalidArgument
        | FilesystemError::LimitExceeded
        | FilesystemError::Unsupported => invalid_argument(),
        FilesystemError::NotFound => {
            FacadeError::new(FacadeErrorCode::NotFound, "文件系统目标不存在", false)
        }
        FilesystemError::OutsideAuthority => FacadeError::new(
            FacadeErrorCode::WorkspaceDenied,
            "文件系统路径越出当前授权范围",
            false,
        ),
        FilesystemError::AlreadyExists => {
            FacadeError::new(FacadeErrorCode::FileChanged, "文件系统目标已存在", false)
        }
        FilesystemError::FileChanged => FacadeError::new(
            FacadeErrorCode::FileChanged,
            "文件系统目标自读取后已发生变化",
            false,
        ),
        FilesystemError::Cancelled => FacadeError::new(
            FacadeErrorCode::ProcessCancelled,
            "文件系统操作已取消",
            true,
        ),
        FilesystemError::Io => {
            FacadeError::new(FacadeErrorCode::Internal, "文件系统操作失败", false)
        }
    }
}

pub(super) fn normalize_document_error(error: DocumentError) -> FacadeError {
    match error {
        DocumentError::InvalidArgument => invalid_argument(),
        DocumentError::NotFound => {
            FacadeError::new(FacadeErrorCode::NotFound, "文档不存在", false)
        }
        DocumentError::OutsideAuthority => FacadeError::new(
            FacadeErrorCode::WorkspaceDenied,
            "文档路径越出当前工作区",
            false,
        ),
        DocumentError::FileChanged => FacadeError::new(
            FacadeErrorCode::FileChanged,
            "文档自读取后已变化或目标已存在",
            false,
        ),
        DocumentError::LimitExceeded => FacadeError::new(
            FacadeErrorCode::OutputTruncated,
            "文档超过本地处理上限",
            false,
        ),
        DocumentError::UnsupportedFormat => {
            FacadeError::new(
                FacadeErrorCode::InvalidArgument,
                "文档格式或目标转换不受支持",
                false,
            )
            .with_details(json!({"field":"path","supported_formats":["txt","md","docx","pdf"],"pdf_mutation":false}))
        }
        DocumentError::UnsupportedContent => FacadeError::new(
            FacadeErrorCode::CapabilityUnavailable,
            "文档包含当前版本无法无损处理的结构",
            false,
        ),
        DocumentError::CorruptDocument => FacadeError::new(
            FacadeErrorCode::InvalidArgument,
            "文档格式损坏或无法解析",
            false,
        ),
        DocumentError::Io => {
            FacadeError::new(FacadeErrorCode::Internal, "文档操作失败", false)
        }
    }
}

pub(super) fn normalize_shell_error(_error: ShellResolveError, selector: ShellSelector) -> FacadeError {
    let message = match selector {
        ShellSelector::Pwsh => {
            "未发现可信 PowerShell Core；可查看 workspace_context.shell_discovery 并使用 windows_powershell 或 auto"
        }
        ShellSelector::WindowsPowershell => {
            "未发现可信 Windows PowerShell；请查看 workspace_context.shell_discovery"
        }
        ShellSelector::Cmd => "未发现可信 cmd.exe；请查看 workspace_context.shell_discovery",
        ShellSelector::Powershell | ShellSelector::Auto => {
            "没有可用的可信命令 Shell；请查看 workspace_context.shell_discovery"
        }
    };
    FacadeError::new(FacadeErrorCode::RuntimeUnavailable, message, false)
}

pub(super) fn normalize_runtime_error(error: CodingToolsRuntimeError) -> FacadeError {
    match error {
        CodingToolsRuntimeError::ProtocolMismatch => FacadeError::new(
            FacadeErrorCode::RuntimeProtocolMismatch,
            "编码运行时协议不兼容",
            false,
        )
        .with_diagnostic(ErrorDiagnostic::new(
            DiagnosticErrorCode::Unavailable,
            DiagnosticPhase::Mcp,
            "protocol_mismatch",
        )),
        CodingToolsRuntimeError::ConnectionUnavailable => FacadeError::new(
            FacadeErrorCode::SessionUnavailable,
            "编码运行时连接不可用",
            true,
        )
        .with_diagnostic(transport_unavailable("connection_unavailable", None)),
        CodingToolsRuntimeError::RequestTimeout => FacadeError::new(
            FacadeErrorCode::OperationTimedOut,
            "命令控制请求已达到 wait_ms 时间预算",
            true,
        )
        .with_diagnostic(ErrorDiagnostic::new(
            DiagnosticErrorCode::Timeout,
            DiagnosticPhase::Transport,
            "request_deadline_expired",
        )),
        CodingToolsRuntimeError::HttpStatus(status) => FacadeError::new(
            FacadeErrorCode::SessionUnavailable,
            "编码运行时传输返回异常 HTTP 状态",
            true,
        )
        .with_diagnostic(transport_unavailable(
            format!("http_{status}"),
            Some(status),
        )),
        CodingToolsRuntimeError::Cancelled => {
            FacadeError::new(FacadeErrorCode::ProcessCancelled, "命令已取消", false)
        }
        CodingToolsRuntimeError::HealthTimeout => FacadeError::new(
            FacadeErrorCode::SessionUnavailable,
            "编码运行时 MCP 健康检查超时",
            true,
        )
        .with_diagnostic(transport_unavailable("health_timeout", None)),
        CodingToolsRuntimeError::UpstreamRpcError => {
            FacadeError::new(FacadeErrorCode::Internal, "编码运行时 MCP 调用失败", false)
                .with_diagnostic(ErrorDiagnostic::new(
                    DiagnosticErrorCode::ExecutionFailed,
                    DiagnosticPhase::Mcp,
                    "upstream_rpc_error",
                ))
        }
        _ => FacadeError::new(
            FacadeErrorCode::RuntimeUnavailable,
            "编码运行时不可用",
            true,
        ),
    }
}

pub(super) fn runtime_fault_name(fault: &RuntimeFault) -> &'static str {
    match fault {
        RuntimeFault::WorkspaceMissing => "workspace_missing",
        RuntimeFault::WorkspaceInvalid => "workspace_invalid",
        RuntimeFault::RuntimeMissing => "runtime_missing",
        RuntimeFault::RuntimeChecksumMismatch => "runtime_checksum_mismatch",
        RuntimeFault::ProcessOwnershipFailed => "process_ownership_failed",
        RuntimeFault::McpSpawnFailed => "mcp_spawn_failed",
        RuntimeFault::McpHealthTimeout => "mcp_health_timeout",
        RuntimeFault::McpExited => "mcp_exited",
        RuntimeFault::PolicyBindFailed => "policy_bind_failed",
        RuntimeFault::PolicyInvalid => "policy_invalid",
        RuntimeFault::PolicyCapabilityUnknown => "policy_capability_unknown",
        RuntimeFault::RuntimeKeyMissing => "runtime_key_missing",
        RuntimeFault::SecretStoreFailed => "secret_store_failed",
        RuntimeFault::SecretInjectionUnsupported => "secret_injection_unsupported",
        RuntimeFault::PortUnavailable => "port_unavailable",
        RuntimeFault::ConfigurationInvalid => "configuration_invalid",
        RuntimeFault::UserStopped => "user_stopped",
        RuntimeFault::Unknown => "unknown",
    }
}

pub(super) fn normalize_coding_edit_error(error: CodingEditError) -> FacadeError {
    match error {
        CodingEditError::FileChanged => FacadeError::new(
            FacadeErrorCode::FileChanged,
            "目标文件自读取后已发生变化",
            false,
        ),
        CodingEditError::PatchConflict => FacadeError::new(
            FacadeErrorCode::PatchConflict,
            "编辑上下文与当前文件不匹配",
            false,
        ),
        CodingEditError::AmbiguousMatch => {
            FacadeError::new(FacadeErrorCode::AmbiguousMatch, "编辑匹配不唯一", false)
        }
        CodingEditError::MultiFilePatchUnsupported => FacadeError::new(
            FacadeErrorCode::InvalidArgument,
            "patch 每次只能修改一个文件；请将多文件修改拆成独立请求",
            false,
        ),
        CodingEditError::NotFound => {
            FacadeError::new(FacadeErrorCode::NotFound, "目标文件不存在", false)
        }
        CodingEditError::InvalidPath => FacadeError::new(
            FacadeErrorCode::WorkspaceDenied,
            "目标路径不在当前工作区权限范围内",
            false,
        ),
        CodingEditError::Io => FacadeError::new(FacadeErrorCode::Internal, "编辑操作未完成", true),
    }
}

pub(crate) fn normalize_path_authority_error(error: PathAuthorityError) -> FacadeError {
    match error {
        PathAuthorityError::InvalidPath | PathAuthorityError::OutsideAuthority => FacadeError::new(
            FacadeErrorCode::WorkspaceDenied,
            "工作区路径参数无效",
            false,
        ),
        PathAuthorityError::NotFound => {
            FacadeError::new(FacadeErrorCode::NotFound, "工作区文件不存在", false)
        }
    }
}

pub(super) fn normalize_private_error(raw: &Value) -> FacadeError {
    let code = raw
        .get("structuredContent")
        .and_then(|value| value.get("error"))
        .and_then(|value| value.get("code"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_uppercase();
    let permission = raw
        .pointer("/structuredContent/error/details/permission")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let public = if code.contains("PATCH_CONTEXT_AMBIGUOUS") {
        FacadeErrorCode::AmbiguousMatch
    } else if code.contains("PATCH_CONTEXT_NOT_FOUND") || code.contains("PATCH_HUNKS_OVERLAP") {
        FacadeErrorCode::PatchConflict
    } else if code == "PATCH_CONFLICT" {
        FacadeErrorCode::FileChanged
    } else if code.contains("SESSION_NOT_FOUND") || code.contains("SESSION_CLOSED") {
        FacadeErrorCode::SessionUnavailable
    } else if code.contains("SHELL_SYNTAX")
        || code.contains("INVALID_SHELL")
        || code.contains("PARSE_ERROR")
    {
        FacadeErrorCode::InvalidShellSyntax
    } else if code.contains("INVALID") {
        FacadeErrorCode::InvalidArgument
    } else if code.contains("NOT_FOUND") || code.contains("MISSING") {
        FacadeErrorCode::NotFound
    } else if code.contains("OUTSIDE_WORKSPACE")
        || code.contains("WORKSPACE_DENIED")
        || code.contains("ABSOLUTE_PATH_DENIED")
        || code.contains("SYMLINK_ESCAPE")
        || permission == "filesystem_escape"
    {
        FacadeErrorCode::WorkspaceDenied
    } else if code.contains("PERMISSION") || code.contains("CAPABILITY") {
        FacadeErrorCode::CapabilityDenied
    } else if code.contains("TIMEOUT") {
        FacadeErrorCode::ProcessTimedOut
    } else if code.contains("CANCEL") {
        FacadeErrorCode::ProcessCancelled
    } else if code.contains("TRUNCAT") {
        FacadeErrorCode::OutputTruncated
    } else {
        FacadeErrorCode::ProcessFailed
    };
    FacadeError::new(public, "WeBridge 工具执行失败", false)
}

pub(super) fn normalize_git_error(raw: &Value) -> FacadeError {
    let error = raw
        .pointer("/structuredContent/error")
        .and_then(Value::as_object);
    let private_code = error
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("GIT_ERROR");
    let private_message = error
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("Git operation failed");
    let code = match private_code {
        "INVALID_ARGUMENT" => FacadeErrorCode::InvalidArgument,
        "NOT_FOUND" => FacadeErrorCode::NotFound,
        "OUTSIDE_WORKSPACE" => FacadeErrorCode::WorkspaceDenied,
        "GIT_TIMEOUT" => FacadeErrorCode::ProcessTimedOut,
        _ => FacadeErrorCode::ProcessFailed,
    };
    FacadeError::new(code, "Git 操作失败", false).with_details(json!({
        "git_error_code":private_code,
        "git_message":private_message
    }))
}

pub(super) fn session_unavailable() -> FacadeError {
    FacadeError::new(FacadeErrorCode::SessionUnavailable, "命令会话不可用", false)
}


pub(crate) fn stable_success(data: Value, text: &str) -> Value {
    let state = data.get("state").cloned().unwrap_or(Value::Null);
    let summary = data
        .get("summary")
        .cloned()
        .unwrap_or_else(|| Value::String(text.to_string()));
    let task_id = data
        .get("task_id")
        .or_else(|| data.get("workflow_id"))
        .cloned()
        .unwrap_or(Value::Null);
    let warnings = data.get("warnings").cloned().unwrap_or_else(|| json!([]));
    let next_step = data.get("next_step").cloned().unwrap_or(Value::Null);
    // The common envelope is always a list; command data additionally names
    // each stream. Do not copy that stream map into the list contract.
    let output_refs = match data.get("output_refs") {
        Some(Value::Array(refs)) => refs.clone(),
        Some(Value::Object(streams)) => streams.values().cloned().collect(),
        _ => Vec::new(),
    };
    json!({
        "content":[{"type":"text","text":text}],
        "structuredContent":{
            "ok":true,
            "state":state,
            "summary":summary,
            "task_id":task_id,
            "warnings":warnings,
            "next_step":next_step,
            "output_refs":output_refs,
            "data":data,
            "error":Value::Null
        },
        "isError":false
    })
}


pub(crate) fn stable_command_error(
    code: FacadeErrorCode,
    message: &str,
    data: Map<String, Value>,
) -> Value {
    let diagnostic = from_canonical_code(code.as_str());
    json!({
        "content":[{"type":"text","text":message}],
        "structuredContent":{
            "ok":false,
            "state":"failed",
            "summary":message,
            "task_id":Value::Null,
            "warnings":[],
            "next_step":Value::Null,
            "output_refs":[],
            "error":{
                "code":code.as_str(),
                "error_code":diagnostic.error_code.as_str(),
                "phase":diagnostic.phase.as_str(),
                "cause":diagnostic.cause,
                "http_status":diagnostic.http_status,
                "message":message,"retryable":false,
                "rule_category":code.safe_rule_category(),"remediation":code.safe_remediation()
            },
            "data":Value::Object(data)
        },
        "isError":true
    })
}




pub(crate) fn public_command_stderr(stderr: &str) -> String {
    if !looks_like_clixml_protocol(stderr) {
        return stderr.to_string();
    }
    let lower = stderr.to_ascii_lowercase();
    if !lower.contains("s=\"error\"") {
        return String::new();
    }
    strip_private_powershell_prologue(&extract_clixml_error_strings(stderr))
}











#[derive(Debug, Clone, Copy)]
pub(super) enum PublicFieldKind {
    String,
    NullableString,
    Boolean,
    Integer,
    NullableInteger,
    StringArray,
}

pub(super) fn sanitize_public_fields(
    source: &Map<String, Value>,
    fields: &[(&str, PublicFieldKind)],
) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|(name, kind)| {
            sanitize_public_value(source.get(*name)?, *kind).map(|value| ((*name).into(), value))
        })
        .collect()
}

fn sanitize_public_value(value: &Value, kind: PublicFieldKind) -> Option<Value> {
    match kind {
        PublicFieldKind::String => value.as_str().map(|value| Value::String(value.into())),
        PublicFieldKind::NullableString => value
            .is_null()
            .then_some(Value::Null)
            .or_else(|| value.as_str().map(|value| Value::String(value.into()))),
        PublicFieldKind::Boolean => value.as_bool().map(Value::Bool),
        PublicFieldKind::Integer => value
            .as_u64()
            .map(Value::from)
            .or_else(|| value.as_i64().map(Value::from)),
        PublicFieldKind::NullableInteger => value
            .is_null()
            .then_some(Value::Null)
            .or_else(|| value.as_u64().map(Value::from))
            .or_else(|| value.as_i64().map(Value::from)),
        PublicFieldKind::StringArray => value.as_array().map(|values| {
            Value::Array(
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|value| Value::String(value.into()))
                    .collect(),
            )
        }),
    }
}

pub(super) fn sanitize_object_array(
    source: &Map<String, Value>,
    target: &mut Map<String, Value>,
    name: &str,
    fields: &[(&str, PublicFieldKind)],
) {
    let Some(values) = source.get(name).and_then(Value::as_array) else {
        return;
    };
    target.insert(
        name.into(),
        Value::Array(
            values
                .iter()
                .filter_map(Value::as_object)
                .map(|value| Value::Object(sanitize_public_fields(value, fields)))
                .collect(),
        ),
    );
}

#[cfg(test)]
pub(super) fn run_workspace_filesystem(workspace: &Path, arguments: Value) -> Result<Value, FacadeError> {
    let authority = crate::workspace::WorkspaceResolver::active_workspace(workspace)
        .map_err(normalize_path_authority_error)?;
    run_workspace_filesystem_with_authority(authority, arguments, FilesystemCancellation::default())
}

#[cfg(test)]
pub(super) fn safe_command_output(raw: &Value) -> String {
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
    let stderr = public_command_stderr(stderr);
    if !stdout.is_empty() || !stderr.is_empty() {
        return [stdout, stderr.as_str()]
            .into_iter()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(if stdout.is_empty() || stderr.is_empty() {
                ""
            } else {
                "\n"
            });
    }
    for key in ["content", "preview", "summary"] {
        if let Some(value) = structured.get(key).and_then(Value::as_str) {
            return value.to_string();
        }
    }
    String::new()
}

#[cfg(test)]
pub(super) fn normalize_image_success(raw: &Value) -> Value {
    let content = raw
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| match item.get("type").and_then(Value::as_str) {
            Some("image") => Some(json!({
                "type":"image",
                "data": item.get("data")?.as_str()?,
                "mimeType": item.get("mimeType")?.as_str()?
            })),
            Some("text") => Some(json!({
                "type":"text",
                "text": item.get("text")?.as_str()?
            })),
            _ => None,
        })
        .collect::<Vec<_>>();
    json!({
        "content": content,
        "structuredContent":{"ok":true,"data":{"kind":"image"}},
        "isError":false
    })
}
