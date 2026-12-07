use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::document::{DocumentEditOperation, DocumentFormat};
use crate::domain::{AdoptionToken, AdoptionTokenHash};
use crate::filesystem::service::FilesystemService;
use crate::workspace::path_authority::{
    WorkspaceResolver, workspace_input_path_valid,
    workspace_relative_path_valid,
};

use super::errors::{FacadeError, FacadeErrorCode};
use super::{
    GitWorkflowAction, PublicFieldKind, WorkflowCheckpoint, WorkflowFailure,
    WorkspaceRuntimeAdapter, command_state_internal_error, invalid_argument,
    normalize_document_error, sanitize_object_array, sanitize_public_fields, stable_success, workflow_checkpoint_error,
};

pub(super) fn compact_project_discovery(
    workspace: &Path,
    authority: &WorkspaceResolver,
    default_cwd: &str,
    git_status: Option<&Value>,
    runtime: &Value,
) -> Value {
    const MAX_COMPACT_MANIFEST_BYTES: usize = 128 * 1024;
    let project_root = authority
        .resolve_existing(default_cwd)
        .ok()
        .unwrap_or_else(|| workspace.to_path_buf());
    let filesystem = FilesystemService::from_authority(authority.clone()).ok();
    let manifest_text = |name: &str| {
        let relative = Path::new(default_cwd)
            .join(name)
            .to_string_lossy()
            .replace('\\', "/");
        filesystem
            .as_ref()?
            .read_bytes_bounded(&relative, MAX_COMPACT_MANIFEST_BYTES)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    };
    let package_json =
        manifest_text("package.json").and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let cargo_toml = manifest_text("Cargo.toml").and_then(|text| text.parse::<toml::Value>().ok());
    let pyproject =
        manifest_text("pyproject.toml").and_then(|text| text.parse::<toml::Value>().ok());

    let package_field = |name: &str| {
        package_json
            .as_ref()
            .and_then(|value| value.get(name))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let toml_project_field = |document: &Option<toml::Value>, table: &str, name: &str| {
        document
            .as_ref()
            .and_then(|value| value.get(table))
            .and_then(|value| value.get(name))
            .and_then(toml::Value::as_str)
            .map(str::to_string)
    };
    let project_name = package_field("name")
        .or_else(|| toml_project_field(&cargo_toml, "package", "name"))
        .or_else(|| toml_project_field(&pyproject, "project", "name"))
        .or_else(|| {
            project_root
                .file_name()
                .and_then(|value| value.to_str())
                .map(str::to_string)
        });
    let project_version = package_field("version")
        .or_else(|| toml_project_field(&cargo_toml, "package", "version"))
        .or_else(|| toml_project_field(&pyproject, "project", "version"));
    let has_node = package_json.is_some();
    let has_rust = cargo_toml.is_some();
    let has_python = pyproject.is_some();
    let project_type = match (has_node, has_rust, has_python) {
        (true, true, _) => Some("node_rust"),
        (true, false, false) => Some("node"),
        (false, true, false) => Some("rust"),
        (false, false, true) => Some("python"),
        (true, false, true) => Some("node_python"),
        (false, true, true) => Some("rust_python"),
        (false, false, false) => None,
    };
    let project_file_exists = |name: &str| {
        let relative = Path::new(default_cwd)
            .join(name)
            .to_string_lossy()
            .replace('\\', "/");
        authority
            .resolve_existing(&relative)
            .is_ok_and(|path| path.is_file())
    };
    let package_manager = package_field("packageManager")
        .and_then(|value| value.split('@').next().map(str::to_string))
        .or_else(|| project_file_exists("pnpm-lock.yaml").then_some("pnpm".to_string()))
        .or_else(|| project_file_exists("yarn.lock").then_some("yarn".to_string()))
        .or_else(|| project_file_exists("package-lock.json").then_some("npm".to_string()))
        .or_else(|| has_rust.then_some("cargo".to_string()));
    let has_npm_build = package_json
        .as_ref()
        .and_then(|value| value.pointer("/scripts/build"))
        .and_then(Value::as_str)
        .is_some();
    let has_npm_test = package_json
        .as_ref()
        .and_then(|value| value.pointer("/scripts/test"))
        .and_then(Value::as_str)
        .is_some();
    let build_system = match (has_npm_build, has_rust) {
        (true, true) => Some("npm+cargo"),
        (true, false) => Some("npm"),
        (false, true) => Some("cargo"),
        _ if has_python => Some("python"),
        _ => None,
    };
    let test_system = match (has_npm_test, has_rust) {
        (true, true) => Some("npm+cargo"),
        (true, false) => Some("npm"),
        (false, true) => Some("cargo"),
        _ if has_python => Some("python"),
        _ => None,
    };
    let git_data = git_status.map(stable_data);
    let git_object = git_data.as_ref().and_then(Value::as_object);
    let git_branch = git_object
        .and_then(|data| data.get("branch"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let git_dirty = git_object
        .and_then(|data| data.get("clean"))
        .and_then(Value::as_bool)
        .map(|clean| !clean);
    let git_changed_count = git_object
        .and_then(|data| data.get("entries"))
        .and_then(Value::as_array)
        .map(|entries| entries.len() as u64);
    let trusted_shells = ["cmd", "powershell_core", "windows_powershell"]
        .into_iter()
        .filter(|name| {
            runtime
                .pointer(&format!("/shells/{name}/trusted"))
                .and_then(Value::as_bool)
                == Some(true)
        })
        .collect::<Vec<_>>();
    json!({
        "project_name": project_name,
        "project_type": project_type,
        "project_version": project_version,
        "git_branch": git_branch,
        "git_dirty": git_dirty,
        "git_changed_count": git_changed_count,
        "package_manager": package_manager,
        "build_system": build_system,
        "test_system": test_system,
        "runtime_availability": {
            "git": runtime.get("git").cloned().unwrap_or(Value::Null),
            "bundled_python": runtime.get("bundled_python").cloned().unwrap_or(Value::Null),
            "bundled_node": runtime.get("bundled_node").cloned().unwrap_or(Value::Null),
            "toolbox": runtime.get("toolbox").cloned().unwrap_or(Value::Null)
        },
        "trusted_shells": trusted_shells
    })
}

pub(super) fn ordinary_workspace_paths_match(expected: &Path, actual: &str) -> bool {
    fn normalize(value: &str) -> String {
        value.replace('/', "\\").trim_end_matches('\\').to_string()
    }
    let expected = normalize(&expected.to_string_lossy());
    let actual = normalize(actual);
    #[cfg(windows)]
    {
        if expected.eq_ignore_ascii_case(&actual) {
            return true;
        }
        let Ok(expected_authority) =
            crate::workspace::WorkspaceResolver::active_workspace(Path::new(&expected))
        else {
            return false;
        };
        let Ok(actual_authority) =
            crate::workspace::WorkspaceResolver::active_workspace(Path::new(&actual))
        else {
            return false;
        };
        match (
            expected_authority.workspace_identity_token(),
            actual_authority.workspace_identity_token(),
        ) {
            (Some(expected_identity), Some(actual_identity)) => {
                expected_identity == actual_identity
            }
            _ => false,
        }
    }
    #[cfg(not(windows))]
    {
        expected == actual
    }
}

pub(super) fn required_document_content(object: &Map<String, Value>) -> Result<&str, FacadeError> {
    object
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(invalid_argument)
}

pub(super) fn document_source_format(
    object: &Map<String, Value>,
    target_path: &str,
) -> Result<DocumentFormat, FacadeError> {
    match object.get("source_format") {
        Some(Value::String(value)) if value == "text" => Ok(DocumentFormat::Text),
        Some(Value::String(value)) if value == "markdown" => Ok(DocumentFormat::Markdown),
        Some(_) => Err(invalid_argument()),
        None => match DocumentFormat::from_path(target_path).map_err(normalize_document_error)? {
            DocumentFormat::Markdown | DocumentFormat::Docx => Ok(DocumentFormat::Markdown),
            DocumentFormat::Text | DocumentFormat::Pdf => Ok(DocumentFormat::Text),
        },
    }
}

pub(super) fn document_edits(object: &Map<String, Value>) -> Result<Vec<DocumentEditOperation>, FacadeError> {
    let values = object
        .get("edits")
        .and_then(Value::as_array)
        .filter(|values| !values.is_empty())
        .ok_or_else(invalid_argument)?;
    values
        .iter()
        .map(|value| {
            let edit = value.as_object().ok_or_else(invalid_argument)?;
            let operation = required_string(edit, "operation")?;
            let block_id = required_string(edit, "block_id")?.to_string();
            match operation {
                "replace" | "insert_before" | "insert_after" => {
                    ensure_only_keys(edit, &["operation", "block_id", "content"])?;
                    let content = edit
                        .get("content")
                        .and_then(Value::as_str)
                        .ok_or_else(invalid_argument)?
                        .to_string();
                    Ok(match operation {
                        "replace" => DocumentEditOperation::Replace { block_id, content },
                        "insert_before" => {
                            DocumentEditOperation::InsertBefore { block_id, content }
                        }
                        "insert_after" => DocumentEditOperation::InsertAfter { block_id, content },
                        _ => unreachable!(),
                    })
                }
                "delete" => {
                    ensure_only_keys(edit, &["operation", "block_id"])?;
                    Ok(DocumentEditOperation::Delete { block_id })
                }
                _ => Err(invalid_argument()),
            }
        })
        .collect()
}

pub(super) fn document_success_summary(action: &str) -> &'static str {
    match action {
        "inspect" => "Document inspected",
        "search" => "Document searched",
        "create" => "Document created",
        "edit" => "Document edited",
        "convert" => "Document converted",
        "rebuild" => "Document rebuilt",
        _ => "Document operation completed",
    }
}

pub(super) fn public_workspace_paths_valid(name: &str, arguments: &Value) -> bool {
    let Some(object) = arguments.as_object() else {
        return true;
    };
    let keys: &[&str] = match name {
        "exec_command" => &["workdir"],
        "filesystem" => &["path", "source", "destination"],
        "git_workflow" | "view_image" => &["path"],
        "document_workflow" => &["path", "source"],
        "agent_workflow" => &["path"],
        _ => &[],
    };
    if keys.iter().any(|key| {
        object
            .get(*key)
            .and_then(Value::as_str)
            .is_some_and(|value| !workspace_input_path_valid(value))
    }) {
        return false;
    }
    if name == "git_workflow"
        && object
            .get("paths")
            .and_then(Value::as_array)
            .is_some_and(|values| {
                values.iter().any(|value| {
                    value
                        .as_str()
                        .is_none_or(|value| !workspace_relative_path_valid(value))
                })
            })
    {
        return false;
    }
    if name == "agent_workflow"
        && object
            .get("directory_changes")
            .and_then(Value::as_array)
            .is_some_and(|changes| {
                changes.iter().any(|change| {
                    change
                        .as_object()
                        .and_then(|change| change.get("path"))
                        .and_then(Value::as_str)
                        .is_none_or(|path| !workspace_relative_path_valid(path))
                })
            })
    {
        return false;
    }
    if name == "filesystem"
        && object.get("action").and_then(Value::as_str) == Some("patch")
        && object
            .get("patch")
            .and_then(Value::as_str)
            .is_some_and(|patch| !public_patch_targets_valid(patch))
    {
        return false;
    }
    true
}

pub(super) fn parse_directory_changes(
    object: &Map<String, Value>,
) -> Result<Vec<(String, String)>, FacadeError> {
    let Some(value) = object.get("directory_changes") else {
        return Ok(Vec::new());
    };
    let changes = value.as_array().ok_or_else(invalid_argument)?;
    if changes.len() > 32 {
        return Err(invalid_argument());
    }
    changes
        .iter()
        .map(|change| {
            let change = change.as_object().ok_or_else(invalid_argument)?;
            if change.len() != 2 || !change.contains_key("action") || !change.contains_key("path") {
                return Err(invalid_argument());
            }
            let action = required_string(change, "action")?;
            if !matches!(action, "create_directory" | "remove_empty_directory") {
                return Err(invalid_argument());
            }
            let path = required_string(change, "path")?;
            if !workspace_relative_path_valid(path) || path == "." {
                return Err(FacadeError::new(
                    FacadeErrorCode::WorkspaceDenied,
                    "目录路径必须位于当前工作区内",
                    false,
                ));
            }
            Ok((action.to_string(), path.to_string()))
        })
        .collect()
}

pub(super) fn resolve_project_workdir<A: WorkspaceRuntimeAdapter>(
    adapter: &A,
    project: &str,
    workdir: &str,
) -> Result<PathBuf, FacadeError> {
    if !workspace_relative_path_valid(project) || !workspace_relative_path_valid(workdir) {
        return Err(FacadeError::new(
            FacadeErrorCode::WorkspaceDenied,
            "工作区路径参数无效",
            false,
        ));
    }
    let requested = Path::new(project).join(workdir);
    let requested = requested.to_str().ok_or_else(|| {
        FacadeError::new(
            FacadeErrorCode::WorkspaceDenied,
            "工作区路径参数无效",
            false,
        )
    })?;
    adapter
        .normalize_workspace_path(requested, false)
        .map(PathBuf::from)
}

pub(super) fn agent_action_allows_write(action: &str) -> bool {
    matches!(
        action,
        "bugfix" | "feature" | "refactor" | "test_failure" | "document" | "resume" | "custom"
    )
}

pub(super) fn agent_action_allows_process(action: &str) -> bool {
    matches!(
        action,
        "diagnose"
            | "bugfix"
            | "feature"
            | "refactor"
            | "test_failure"
            | "build_release"
            | "resume"
            | "custom"
    )
}

pub(super) fn public_patch_targets_valid(patch: &str) -> bool {
    let mut lines = patch.lines();
    if lines.next() != Some("*** Begin Patch") {
        return false;
    }
    let mut saw_operation = false;
    let mut saw_end = false;
    for line in lines {
        if line == "*** End Patch" {
            saw_end = true;
            break;
        }
        let target = [
            "*** Add File: ",
            "*** Update File: ",
            "*** Delete File: ",
            "*** Move to: ",
        ]
        .into_iter()
        .find_map(|prefix| line.strip_prefix(prefix));
        if let Some(target) = target {
            saw_operation = true;
            if !workspace_relative_path_valid(target) {
                return false;
            }
        } else if line.starts_with("*** ") && line != "*** End of File" {
            return false;
        }
    }
    saw_operation
        && saw_end
        && !patch
            .lines()
            .skip_while(|line| *line != "*** End Patch")
            .skip(1)
            .any(|line| !line.is_empty())
}

pub(super) fn object_args(value: &Value) -> Result<&Map<String, Value>, FacadeError> {
    value.as_object().ok_or_else(invalid_argument)
}

pub(super) fn workflow_value(value: &Value) -> Result<Value, FacadeError> {
    Ok(value.clone())
}

pub(super) fn workflow_object_args(value: &Value) -> Result<Map<String, Value>, FacadeError> {
    value.as_object().cloned().ok_or_else(invalid_argument)
}

pub(super) fn ensure_checkpoint_slot_available<A: WorkspaceRuntimeAdapter>(
    adapter: &A,
) -> Result<(), FacadeError> {
    let Some(stored) = adapter.load_workflow_checkpoint()? else {
        return Ok(());
    };
    let checkpoint: WorkflowCheckpoint =
        serde_json::from_value(stored).map_err(workflow_checkpoint_error)?;
    if checkpoint.completed {
        return Ok(());
    }
    Err(FacadeError::new(
        FacadeErrorCode::SessionUnavailable,
        "an incomplete durable workflow already exists; resume or cancel it before starting another side-effecting workflow",
        false,
    ))
}

pub(super) fn ensure_coding_git_baseline<A: WorkspaceRuntimeAdapter>(
    adapter: &mut A,
    checkpoint: &WorkflowCheckpoint,
    request_id: Option<&Value>,
) -> Result<(), FacadeError> {
    let Some(saved_datum) = checkpoint.git_before.as_ref() else {
        return Ok(());
    };
    let saved_value = workflow_value(saved_datum)?;
    let Some(saved) = saved_value.as_object() else {
        return Ok(());
    };
    if saved.get("is_repo").and_then(Value::as_bool) != Some(true) {
        return Ok(());
    }
    let original = workflow_object_args(&checkpoint.arguments)?;
    let project_path = original.get("path").and_then(Value::as_str).unwrap_or(".");
    let project = adapter.project_context(project_path)?;
    let selected_path = project
        .get("selected_path")
        .and_then(Value::as_str)
        .ok_or_else(command_state_internal_error)?;
    let current = adapter.git_workflow(
        GitWorkflowAction::Status,
        json!({"path":selected_path}),
        request_id,
    )?;
    let current = stable_data(&current);
    let same_root = saved.get("repository_root") == current.get("repository_root");
    let same_head =
        saved.get("head").and_then(Value::as_str) == current.get("head").and_then(Value::as_str);
    if same_root && same_head {
        return Ok(());
    }
    Err(FacadeError::new(
        FacadeErrorCode::FileChanged,
        "coding task Git baseline changed; run prepare again before continuing",
        false,
    ))
}

pub(super) fn persist_agent_checkpoint<A: WorkspaceRuntimeAdapter>(
    adapter: &A,
    checkpoint: &WorkflowCheckpoint,
) -> Result<(), FacadeError> {
    let mut checkpoint = checkpoint.clone();
    let newly_redacted = sanitize_workflow_arguments(&mut checkpoint.arguments);
    checkpoint
        .redacted_stdin_command_indices
        .extend(newly_redacted);
    checkpoint.redacted_stdin_command_indices.sort_unstable();
    checkpoint.redacted_stdin_command_indices.dedup();
    let value = serde_json::to_value(checkpoint).map_err(workflow_checkpoint_error)?;
    adapter.save_workflow_checkpoint(&value)
}

pub(super) fn sanitize_workflow_arguments(arguments: &mut Value) -> Vec<usize> {
    let mut redacted = Vec::new();
    let commands = match arguments {
        Value::Object(arguments) => arguments.get_mut("commands"),
        _ => None,
    };
    if let Some(Value::Array(commands)) = commands {
        for (index, command) in commands.iter_mut().enumerate() {
            if let Value::Object(object) = command {
                if object.remove("stdin").is_some() {
                    redacted.push(index);
                }
            }
        }
    }
    redacted
}

pub(super) fn terminalize_legacy_checkpoint_failure<A: WorkspaceRuntimeAdapter>(
    adapter: &A,
    checkpoint: &mut Option<WorkflowCheckpoint>,
    code: &str,
) -> Result<(), FacadeError> {
    let Some(checkpoint) = checkpoint.as_mut() else {
        return Ok(());
    };
    checkpoint.current_step = Some("failed".into());
    checkpoint.next_step = None;
    checkpoint.completed = true;
    checkpoint.directory_inflight = false;
    checkpoint.patch_inflight = false;
    checkpoint.command_inflight = false;
    checkpoint.current_session_id = None;
    checkpoint.failure = Some(WorkflowFailure::new(code, Some("failed")));
    persist_agent_checkpoint(adapter, checkpoint)
}

pub(super) fn expected_files_from_checkpoint(checkpoint: &WorkflowCheckpoint) -> Map<String, Value> {
    let mut expected = Map::new();
    for entry in &checkpoint.files_read {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(path) = object
            .get("path")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let Some(identity) = object
            .get("content_sha256")
            .and_then(Value::as_str)
            .filter(|value| {
                value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        else {
            continue;
        };
        expected.insert(path.to_string(), Value::String(identity.to_string()));
    }
    expected
}

pub(super) fn ensure_only_keys(object: &Map<String, Value>, allowed: &[&str]) -> Result<(), FacadeError> {
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid_argument());
    }
    Ok(())
}

pub(super) fn required_string<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a str, FacadeError> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(invalid_argument)
}

pub(super) fn required_workflow_string<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a str, FacadeError> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(invalid_argument)
}

pub(super) fn optional_bool(
    object: &Map<String, Value>,
    key: &str,
    default: bool,
) -> Result<bool, FacadeError> {
    match object.get(key) {
        None => Ok(default),
        Some(value) => value.as_bool().ok_or_else(invalid_argument),
    }
}

pub(super) fn optional_u64(object: &Map<String, Value>, key: &str, default: u64) -> Result<u64, FacadeError> {
    match object.get(key) {
        None => Ok(default),
        Some(value) => value.as_u64().ok_or_else(invalid_argument),
    }
}

pub(super) fn optional_u64_value(object: &Map<String, Value>, key: &str) -> Result<Option<u64>, FacadeError> {
    match object.get(key) {
        None => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(invalid_argument),
    }
}

pub(super) fn optional_usize(
    object: &Map<String, Value>,
    key: &str,
    default: usize,
) -> Result<usize, FacadeError> {
    usize::try_from(optional_u64(object, key, default as u64)?).map_err(|_| invalid_argument())
}

pub(super) fn optional_u32(object: &Map<String, Value>, key: &str, default: u32) -> Result<u32, FacadeError> {
    u32::try_from(optional_u64(object, key, u64::from(default))?).map_err(|_| invalid_argument())
}

pub(super) fn optional_choice(
    object: &Map<String, Value>,
    key: &str,
    allowed: &[&str],
) -> Result<Option<String>, FacadeError> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    let value = value.as_str().ok_or_else(invalid_argument)?;
    allowed
        .contains(&value)
        .then(|| value.to_string())
        .ok_or_else(invalid_argument)
        .map(Some)
}

pub(super) fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn typed_expected_files(
    values: &Map<String, Value>,
) -> Result<BTreeMap<String, String>, FacadeError> {
    values
        .iter()
        .map(|(path, hash)| {
            let hash = hash.as_str().filter(|value| valid_sha256(value))?;
            Some((path.clone(), hash.to_string()))
        })
        .collect::<Option<BTreeMap<_, _>>>()
        .ok_or_else(invalid_argument)
}

pub(super) fn coding_checkpoint_result(checkpoint: &WorkflowCheckpoint, state: &str, text: &str) -> Value {
    stable_success(
        json!({
            "action":checkpoint.arguments.get("action").and_then(Value::as_str),
            "phase":checkpoint.current_step,
            "workflow_id":checkpoint.workflow_id,
            "task_id":checkpoint.workflow_id,
            "state":state,
            "summary":text,
            "next_step":checkpoint.next_step,
            "warnings":[],
            "output_refs":checkpoint.output_refs,
            "modified_files":checkpoint.modified_files,
            "test_results":checkpoint.test_results,
            "build_results":checkpoint.build_results,
            "failure":checkpoint.failure,
            "git_before":checkpoint.git_before,
            "git_after":checkpoint.git_after,
            "completed":checkpoint.completed
        }),
        text,
    )
}

pub(super) fn new_workflow_adoption_token() -> AdoptionToken {
    AdoptionToken::new(crate::security::random_prefixed_id("lb-workflow-adopt-"))
}

pub(super) fn hash_workflow_adoption_token(token: &AdoptionToken) -> AdoptionTokenHash {
    let digest = Sha256::digest(token.expose().as_bytes());
    AdoptionTokenHash::new(format!("{digest:x}"))
}

pub(super) fn workflow_adoption_token_matches(
    checkpoint: &WorkflowCheckpoint,
    candidate: Option<&str>,
) -> bool {
    let Some(candidate) = candidate.filter(|value| !value.is_empty()) else {
        return false;
    };
    checkpoint.adoption_token_hash.as_ref()
        == Some(&hash_workflow_adoption_token(&AdoptionToken::new(
            candidate,
        )))
}

pub(super) fn normalize_git_success(action: GitWorkflowAction, raw: &Value) -> Value {
    let source = raw
        .get("structuredContent")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut data = match action {
        GitWorkflowAction::Status => sanitize_public_fields(
            &source,
            &[
                ("is_repo", PublicFieldKind::Boolean),
                ("path", PublicFieldKind::String),
                ("repository_root", PublicFieldKind::NullableString),
                ("branch", PublicFieldKind::NullableString),
                ("head", PublicFieldKind::NullableString),
                ("upstream", PublicFieldKind::NullableString),
                ("ahead", PublicFieldKind::Integer),
                ("behind", PublicFieldKind::Integer),
                ("clean", PublicFieldKind::Boolean),
                ("truncated", PublicFieldKind::Boolean),
            ],
        ),
        GitWorkflowAction::Diff => sanitize_public_fields(
            &source,
            &[
                ("diff", PublicFieldKind::String),
                ("truncated", PublicFieldKind::Boolean),
                ("truncated_by", PublicFieldKind::NullableString),
                ("output_bytes", PublicFieldKind::Integer),
                ("output_lines", PublicFieldKind::Integer),
                ("warnings", PublicFieldKind::StringArray),
            ],
        ),
        GitWorkflowAction::Log => sanitize_public_fields(
            &source,
            &[
                ("is_repo", PublicFieldKind::Boolean),
                ("ref", PublicFieldKind::String),
                ("path", PublicFieldKind::String),
                ("max_count", PublicFieldKind::Integer),
                ("skip", PublicFieldKind::Integer),
                ("truncated", PublicFieldKind::Boolean),
                ("warnings", PublicFieldKind::StringArray),
            ],
        ),
        GitWorkflowAction::Show => sanitize_public_fields(
            &source,
            &[
                ("is_repo", PublicFieldKind::Boolean),
                ("rev", PublicFieldKind::String),
                ("content", PublicFieldKind::String),
                ("truncated", PublicFieldKind::Boolean),
                ("truncated_by", PublicFieldKind::NullableString),
                ("output_bytes", PublicFieldKind::Integer),
                ("output_lines", PublicFieldKind::Integer),
                ("warnings", PublicFieldKind::StringArray),
            ],
        ),
        GitWorkflowAction::Blame => sanitize_public_fields(
            &source,
            &[
                ("is_repo", PublicFieldKind::Boolean),
                ("path", PublicFieldKind::String),
                ("rev", PublicFieldKind::NullableString),
                ("start_line", PublicFieldKind::Integer),
                ("end_line", PublicFieldKind::NullableInteger),
                ("max_lines", PublicFieldKind::Integer),
                ("truncated", PublicFieldKind::Boolean),
                ("warnings", PublicFieldKind::StringArray),
            ],
        ),
    };
    match action {
        GitWorkflowAction::Status => sanitize_object_array(
            &source,
            &mut data,
            "entries",
            &[
                ("path", PublicFieldKind::String),
                ("original_path", PublicFieldKind::NullableString),
                ("index_status", PublicFieldKind::String),
                ("worktree_status", PublicFieldKind::String),
            ],
        ),
        GitWorkflowAction::Diff | GitWorkflowAction::Show => sanitize_object_array(
            &source,
            &mut data,
            "files",
            &[
                ("path", PublicFieldKind::String),
                ("status", PublicFieldKind::String),
                ("binary", PublicFieldKind::Boolean),
            ],
        ),
        GitWorkflowAction::Log => sanitize_object_array(
            &source,
            &mut data,
            "commits",
            &[
                ("hash", PublicFieldKind::String),
                ("short_hash", PublicFieldKind::String),
                ("author_name", PublicFieldKind::String),
                ("author_email", PublicFieldKind::String),
                ("author_date", PublicFieldKind::String),
                ("subject", PublicFieldKind::String),
            ],
        ),
        GitWorkflowAction::Blame => sanitize_object_array(
            &source,
            &mut data,
            "lines",
            &[
                ("commit", PublicFieldKind::String),
                ("original_line", PublicFieldKind::Integer),
                ("line", PublicFieldKind::Integer),
                ("author", PublicFieldKind::String),
                ("author_mail", PublicFieldKind::String),
                ("author_time", PublicFieldKind::String),
                ("summary", PublicFieldKind::String),
                ("content", PublicFieldKind::String),
            ],
        ),
    }
    stable_success(Value::Object(data), "Git workflow completed")
}

pub(super) fn stable_data(value: &Value) -> Value {
    value
        .get("structuredContent")
        .and_then(|structured| structured.get("data"))
        .cloned()
        .unwrap_or(Value::Null)
}

