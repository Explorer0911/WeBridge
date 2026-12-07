use std::collections::BTreeSet;
use crate::execution::output_handles::MAX_LOCAL_RETAINED_OUTPUT_HANDLES;
use super::super::public_contract::{EXEC_COMMAND_FIELDS, public_tool_schema};

use std::time::Instant;

use crate::document::DocumentFormat;
use crate::domain::{ExecutionId, ExecutionTerminal};

use super::helpers::{normalize_image_success, safe_command_output};
use super::task_ops::{PublicCommandSession, execution_terminal_from_result};
use super::*;


fn test_task_state(label: &str) -> ExecutionRegistry {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    ExecutionRegistry::open_at(std::env::temp_dir().join(format!(
        "webridge-facade-task-state-{label}-{}-{nonce}.json",
        std::process::id()
    )))
    .unwrap()
}

fn bind_test_session(
    sessions: &mut PublicCommandSessions,
    task_state: &ExecutionRegistry,
    private: &str,
) -> String {
    let public = sessions
        .start_session(task_state, None, None)
        .unwrap()
        .public_session_id;
    sessions
        .bind_private_session(task_state, &public, private)
        .unwrap();
    public
}

struct FakeAdapter {
    catalog: Value,
    checkpoint: std::sync::Arc<std::sync::Mutex<Option<Value>>>,
}

impl FakeAdapter {
    fn new(catalog: Value) -> Self {
        Self {
            catalog,
            checkpoint: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }
}

fn fake_document_result(request: DocumentRequest) -> DocumentResult {
    match request {
        DocumentRequest::Inspect {
            path, start_block, ..
        } => DocumentResult::Inspect {
            path,
            format: DocumentFormat::Text,
            sha256: "a".repeat(64),
            total_bytes: 4,
            start_block,
            end_block: Some(start_block),
            total_blocks: 1,
            blocks: vec![crate::document::DocumentBlock {
                id: "block-1".into(),
                kind: crate::document::DocumentBlockKind::Paragraph,
                text: "old".into(),
                level: None,
            }],
            text: "old".into(),
            truncated: false,
        },
        DocumentRequest::Search { path, .. } => DocumentResult::Search {
            path,
            format: DocumentFormat::Text,
            sha256: "a".repeat(64),
            matches: Vec::new(),
            total_blocks: 1,
            truncated: false,
        },
        DocumentRequest::Create { path, .. } => DocumentResult::Create {
            path,
            format: DocumentFormat::Text,
            sha256: "b".repeat(64),
            bytes: 3,
        },
        DocumentRequest::Edit { path, edits, .. } => DocumentResult::Edit {
            path,
            format: DocumentFormat::Text,
            sha256: "c".repeat(64),
            applied_edits: edits.len(),
        },
        DocumentRequest::Convert { source, path } => DocumentResult::Convert {
            source,
            path,
            source_format: DocumentFormat::Text,
            format: DocumentFormat::Markdown,
            source_sha256: "a".repeat(64),
            sha256: "d".repeat(64),
            bytes: 3,
        },
        DocumentRequest::Rebuild { path, .. } => DocumentResult::Rebuild {
            path,
            format: DocumentFormat::Text,
            sha256: "e".repeat(64),
            bytes: 7,
        },
    }
}

impl WorkspaceRuntimeAdapter for FakeAdapter {
    fn negotiate(&mut self) -> Result<(), FacadeError> {
        validate_runtime_capabilities(&self.catalog)
    }

    fn validate_workspace_identity(&self) -> Result<(), FacadeError> {
        Ok(())
    }

    fn workspace_context(&mut self, _request_id: Option<&Value>) -> Result<Value, FacadeError> {
        Ok(stable_success(json!({}), "ok"))
    }

    fn normalize_workspace_path(
        &self,
        path: &str,
        allow_missing_leaf: bool,
    ) -> Result<String, FacadeError> {
        if !allow_missing_leaf && path == "new.txt" {
            return Err(FacadeError::new(
                FacadeErrorCode::NotFound,
                "missing",
                false,
            ));
        }
        Ok(path.replace('\\', "/"))
    }

    fn project_context(&self, path: &str) -> Result<Value, FacadeError> {
        Ok(json!({"selected_path":path}))
    }

    fn coding_context(
        &self,
        _project_path: &str,
        _objective: &str,
    ) -> Result<Value, FacadeError> {
        Ok(json!({
            "instructions":[],
            "important_files":["safe/doc.txt"],
            "related_files":["safe/doc.txt"],
            "relevant_ranges":[],
            "files_read":[{
                "path":"safe/doc.txt",
                "start_line":1,
                "end_line":1,
                "content_sha256":"a".repeat(64)
            }]
        }))
    }

    fn coding_verification_plan(&self, _project_path: &str) -> Result<Vec<Value>, FacadeError> {
        Ok(vec![json!({
            "command":"echo verify",
            "shell":"cmd",
            "workdir":"."
        })])
    }

    fn verify_coding_edit_preconditions(
        &self,
        _expected: &Map<String, Value>,
    ) -> Result<(), FacadeError> {
        Ok(())
    }

    fn apply_coding_patch(
        &self,
        _patch: &str,
        _expected: &Map<String, Value>,
    ) -> Result<Vec<String>, FacadeError> {
        Ok(vec!["safe/doc.txt".into()])
    }

    fn apply_directory_change(
        &mut self,
        action: &str,
        path: &str,
    ) -> Result<Value, FacadeError> {
        Ok(json!({"action":action,"path":path,"changed":true}))
    }

    fn execute_shell(
        &mut self,
        _request: ShellCommandRequest,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        Ok(stable_success(json!({}), "ok"))
    }

    fn control_command(
        &mut self,
        _action: CommandControlAction,
        _arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        Ok(stable_success(json!({}), "ok"))
    }

    fn git_workflow(
        &mut self,
        _action: GitWorkflowAction,
        _arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        Ok(stable_success(json!({}), "ok"))
    }

    fn execute_document(
        &self,
        request: DocumentRequest,
    ) -> Result<DocumentResult, FacadeError> {
        Ok(fake_document_result(request))
    }

    fn apply_workflow_patch(
        &mut self,
        _arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        Ok(stable_success(json!({"applied":true}), "ok"))
    }

    fn inspect_image(
        &mut self,
        _arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        Ok(stable_success(json!({}), "ok"))
    }

    fn root_is_running(&self) -> Result<Option<bool>, CodingToolsRuntimeError> {
        Ok(Some(true))
    }

    fn reap_command_sessions(&mut self) -> Result<(), FacadeError> {
        Ok(())
    }

    fn has_running_execution(&self) -> bool {
        false
    }

    fn load_workflow_checkpoint(&self) -> Result<Option<Value>, FacadeError> {
        Ok(self
            .checkpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    fn save_workflow_checkpoint(&self, checkpoint: &Value) -> Result<(), FacadeError> {
        *self
            .checkpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(checkpoint.clone());
        Ok(())
    }

    fn clear_workflow_checkpoint(&self) -> Result<(), FacadeError> {
        *self
            .checkpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        Ok(())
    }
}

#[derive(Clone)]
struct ResumeFixtureState {
    checkpoint: std::sync::Arc<std::sync::Mutex<Option<Value>>>,
    directory_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    patch_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    execute_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    last_stdin: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    git_head: std::sync::Arc<std::sync::Mutex<String>>,
    terminal_status: std::sync::Arc<std::sync::Mutex<String>>,
    failure_stage: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

impl ResumeFixtureState {
    fn new() -> Self {
        Self {
            checkpoint: std::sync::Arc::new(std::sync::Mutex::new(None)),
            directory_calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            patch_calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            execute_calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            last_stdin: std::sync::Arc::new(std::sync::Mutex::new(None)),
            git_head: std::sync::Arc::new(std::sync::Mutex::new("HEAD-STABLE".into())),
            terminal_status: std::sync::Arc::new(std::sync::Mutex::new("completed".into())),
            failure_stage: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }

    fn fails_at(&self, stage: &str) -> bool {
        self.failure_stage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_deref()
            == Some(stage)
    }
}

struct ResumeAdapter {
    catalog: Value,
    state: ResumeFixtureState,
    first_execution_runs: bool,
}

impl WorkspaceRuntimeAdapter for ResumeAdapter {
    fn negotiate(&mut self) -> Result<(), FacadeError> {
        validate_runtime_capabilities(&self.catalog)
    }

    fn validate_workspace_identity(&self) -> Result<(), FacadeError> {
        Ok(())
    }

    fn workspace_context(&mut self, _request_id: Option<&Value>) -> Result<Value, FacadeError> {
        if self.state.fails_at("workspace") {
            return Err(FacadeError::new(
                FacadeErrorCode::RuntimeUnavailable,
                "fixture failure",
                false,
            ));
        }
        Ok(stable_success(json!({}), "ok"))
    }

    fn normalize_workspace_path(
        &self,
        path: &str,
        _allow_missing_leaf: bool,
    ) -> Result<String, FacadeError> {
        Ok(path.replace('\\', "/"))
    }

    fn project_context(&self, path: &str) -> Result<Value, FacadeError> {
        Ok(json!({"selected_path":path}))
    }

    fn coding_context(
        &self,
        _project_path: &str,
        _objective: &str,
    ) -> Result<Value, FacadeError> {
        Ok(json!({
            "instructions":[],
            "important_files":["safe/doc.txt"],
            "related_files":["safe/doc.txt"],
            "relevant_ranges":[],
            "files_read":[{
                "path":"safe/doc.txt",
                "start_line":1,
                "end_line":1,
                "content_sha256":"a".repeat(64)
            }]
        }))
    }

    fn coding_verification_plan(&self, _project_path: &str) -> Result<Vec<Value>, FacadeError> {
        Ok(Vec::new())
    }

    fn verify_coding_edit_preconditions(
        &self,
        _expected: &Map<String, Value>,
    ) -> Result<(), FacadeError> {
        Ok(())
    }

    fn apply_coding_patch(
        &self,
        _patch: &str,
        _expected: &Map<String, Value>,
    ) -> Result<Vec<String>, FacadeError> {
        Ok(vec!["safe/doc.txt".into()])
    }

    fn apply_directory_change(
        &mut self,
        action: &str,
        path: &str,
    ) -> Result<Value, FacadeError> {
        if self.state.fails_at("directory") {
            return Err(FacadeError::new(
                FacadeErrorCode::RuntimeUnavailable,
                "fixture failure",
                false,
            ));
        }
        self.state
            .directory_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(json!({"action":action,"path":path,"changed":true}))
    }

    fn execute_shell(
        &mut self,
        request: ShellCommandRequest,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        if self.state.fails_at("command") {
            return Err(FacadeError::new(
                FacadeErrorCode::RuntimeUnavailable,
                "fixture failure",
                false,
            ));
        }
        *self
            .state
            .last_stdin
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = request.stdin.clone();
        let call = self
            .state
            .execute_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.first_execution_runs && call == 0 {
            return Ok(stable_success(
                json!({"status":"running","session_id":"lb-session-resume-fixture","output":""}),
                "running",
            ));
        }
        Ok(stable_success(
            json!({
                "status":"completed",
                "session_id":format!("lb-session-completed-{call}"),
                "output":request.execution.command
            }),
            "completed",
        ))
    }

    fn control_command(
        &mut self,
        _action: CommandControlAction,
        _arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        Err(session_unavailable())
    }

    fn git_workflow(
        &mut self,
        _action: GitWorkflowAction,
        _arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        if self.state.fails_at("git") {
            return Err(FacadeError::new(
                FacadeErrorCode::RuntimeUnavailable,
                "fixture failure",
                false,
            ));
        }
        let head = self
            .state
            .git_head
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        Ok(stable_success(
            json!({"is_repo":true,"repository_root":".","branch":"main","head":head,"clean":true,"entries":[]}),
            "ok",
        ))
    }

    fn apply_workflow_patch(
        &mut self,
        _arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        if self.state.fails_at("patch") {
            return Err(FacadeError::new(
                FacadeErrorCode::RuntimeUnavailable,
                "fixture failure",
                false,
            ));
        }
        self.state
            .patch_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(stable_success(json!({"applied":true}), "ok"))
    }

    fn inspect_image(
        &mut self,
        _arguments: Value,
        _request_id: Option<&Value>,
    ) -> Result<Value, FacadeError> {
        Ok(stable_success(json!({}), "ok"))
    }

    fn root_is_running(&self) -> Result<Option<bool>, CodingToolsRuntimeError> {
        Ok(Some(true))
    }

    fn reap_command_sessions(&mut self) -> Result<(), FacadeError> {
        Ok(())
    }

    fn has_running_execution(&self) -> bool {
        false
    }

    fn load_workflow_checkpoint(&self) -> Result<Option<Value>, FacadeError> {
        Ok(self
            .state
            .checkpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    fn save_workflow_checkpoint(&self, checkpoint: &Value) -> Result<(), FacadeError> {
        *self
            .state
            .checkpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(checkpoint.clone());
        Ok(())
    }

    fn clear_workflow_checkpoint(&self) -> Result<(), FacadeError> {
        *self
            .state
            .checkpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        Ok(())
    }

    fn durable_command_terminal(&self, session_id: &str) -> Option<Value> {
        if session_id != "lb-session-resume-fixture" {
            return None;
        }
        let status = self
            .state
            .terminal_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let data = Map::from_iter([
            ("status".into(), Value::String(status.clone())),
            ("session_id".into(), Value::String(session_id.to_string())),
        ]);
        if status == "completed" {
            Some(stable_success(Value::Object(data), "completed"))
        } else {
            Some(stable_command_error(
                FacadeErrorCode::SessionUnavailable,
                "session lost",
                data,
            ))
        }
    }
}

fn policy() -> CapabilityPolicy {
    CapabilityPolicy::from_toml(include_str!("../../../../runtime-policy.toml")).unwrap()
}

fn compatible_catalog() -> Value {
    serde_json::from_str(include_str!(
        "../../../../compatibility/coding-tools/0.2.2/tools-list.json"
    ))
    .unwrap()
}


mod command_and_output;
mod diagnostics_and_toolbox;
mod registry_and_contract;
mod schema43_filesystem_facade_tests;
mod workflow_resume;
