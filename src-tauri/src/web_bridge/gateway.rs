use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::filesystem::service::FilesystemService;

use super::{
    HttpReply,
    oauth::now_unix_ms,
    tasks::PresetTasks,
};

mod approvals;
mod command_exec;
mod file_mutations;
mod file_ops;
mod output;
mod rpc_dispatch;
mod tools_schema;

#[allow(unused_imports)]
pub(crate) use approvals::ReviewOutcome;
#[allow(unused_imports)]
pub(crate) use command_exec::{
    ApprovedShellJob, DeferredCommand, RpcDispatch, ShellCommand, ShellConcurrencyGate,
    ShellSlotGuard, run_approved_shell, shell_log_summary,
};
#[allow(unused_imports)]
pub(super) use command_exec::{
    CommandOutput, OutputObserver, preset_command, powershell_command, run_command, run_command_observed,
};
use rpc_dispatch::{load_persisted_sessions, persist_sessions_to};
pub(super) use file_ops::outline_entries;

pub(crate) const LIMIT: usize = 256 * 1024;
pub(super) const LARGE_SLICE_READ_LIMIT: usize = 2 * 1024 * 1024;
pub(super) const MAX_EDIT_FILE_BYTES: usize = 512 * 1024;
pub(crate) const TTL: Duration = Duration::from_secs(600);
pub(crate) const SESSION_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
pub(crate) const PUBLIC_PATH: &str = "/mcp";
pub(super) const MAX_LIST_RESULTS: usize = 150;
pub(super) const MAX_READ_LINES: usize = 400;
pub(super) const MAX_BATCH_READ_FILES: usize = 20;
pub(super) const MAX_BATCH_READ_BYTES: usize = 64 * 1024;
pub(super) const MAX_OUTLINE_ENTRIES: usize = 200;
pub(super) const MAX_BATCH_EDITS: usize = 50;
const MAX_PRESETS: usize = 32;
pub(super) const PRESET_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const MAX_PRESET_OUTPUT_BYTES: usize = 16 * 1024;
pub(super) const MAX_SHELL_COMMAND_BYTES: usize = 4096;
pub(super) const MAX_SHELL_OUTPUT_BYTES: usize = 12 * 1024;
pub(super) const MIN_SHELL_TIMEOUT_SECS: u64 = 5;
pub(super) const MAX_SHELL_TIMEOUT_SECS: u64 = 120;
const MAX_CONCURRENT_SHELL_COMMANDS: usize = 2;
pub(super) const GIT_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const MAX_GIT_OUTPUT_BYTES: usize = 24 * 1024;
pub(super) const MAX_FIND_RESULTS: usize = 200;
pub(super) const MAX_SEARCH_BYTES: usize = 32 * 1024;
pub(super) const MAX_UNDO_RECORDS: usize = 30;
pub(super) const MAX_UNDO_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PermissionLevel {
    #[serde(alias = "read_only")]
    ReadOnly,
    Approval,
    #[default]
    #[serde(alias = "auto_read")]
    AutoRead,
    #[serde(alias = "direct_read_write")]
    DirectReadWrite,
}

const ALLOWED_EXTENSIONS: &[&str] = &[
    "txt", "md", "csv", "json", "toml", "yaml", "yml", "xml", "html", "htm", "css", "scss", "js",
    "jsx", "mjs", "cjs", "ts", "tsx", "py", "rs", "go", "java", "kt", "c", "cc", "cpp", "h",
    "hpp", "cs", "sql", "sh", "ps1", "bat", "cmd", "ini", "cfg", "f", "f90", "vue", "svelte",
];

pub(super) const IGNORED_TREE_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "__pycache__",
    ".venv",
    "venv",
    ".next",
    ".nuxt",
];

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    pub(crate) id: String,
    pub(crate) action: &'static str,
    pub(crate) path: String,
    pub(crate) before: Option<String>,
    pub(crate) after: Option<String>,
    pub(crate) created_at_ms: u64,
    pub(crate) expires_at_ms: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileChangeRecord {
    pub(crate) id: String,
    pub(crate) action: &'static str,
    pub(crate) path: String,
    pub(crate) before: Option<String>,
    pub(crate) after: String,
    pub(crate) after_sha256: String,
    pub(crate) created_at_ms: u64,
    pub(crate) reverted: bool,
}

pub(crate) struct Ticket {
    pub(super) owner: String,
    pub(super) issued: Instant,
    pub(crate) preview: Preview,
    pub(super) sha: Option<String>,
    pub(super) shell: Option<ShellCommand>,
    pub(super) async_task: bool,
    pub(crate) result: Option<Value>,
}


#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PresetCommand {
    pub(crate) name: String,
    pub(crate) command: String,
    #[serde(default)]
    pub(crate) args: Vec<String>,
    #[serde(default)]
    pub(crate) description: String,
}

pub(crate) fn validate_presets(raw: Vec<PresetCommand>) -> Result<Vec<PresetCommand>, String> {
    if raw.len() > MAX_PRESETS {
        return Err(format!("最多配置 {MAX_PRESETS} 条预设命令"));
    }
    let mut cleaned = Vec::with_capacity(raw.len());
    let mut seen = Vec::with_capacity(raw.len());
    for item in raw {
        let name = item.name.trim().to_owned();
        if name.is_empty()
            || name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        {
            return Err("预设名称仅支持 1-64 位字母、数字及 - _ . :".into());
        }
        let lower = name.to_ascii_lowercase();
        if seen.contains(&lower) {
            return Err(format!("预设名称重复: {name}"));
        }
        seen.push(lower);

        let command = item.command.trim().to_owned();
        if command.is_empty()
            || command.len() > 260
            || command.chars().any(|c| c.is_control())
            || command.contains('&')
            || command.contains('|')
            || command.contains(';')
            || command.contains('>')
            || command.contains('<')
        {
            return Err(format!("预设 {name} 的可执行程序名不合法"));
        }

        if item.args.len() > 32 {
            return Err(format!("预设 {name} 的参数数量超过上限（32）"));
        }
        let mut args = Vec::with_capacity(item.args.len());
        for arg in item.args {
            if arg.len() > 512 || arg.chars().any(|c| c == '\0' || c == '\r' || c == '\n') {
                return Err(format!("预设 {name} 包含非法参数"));
            }
            args.push(arg);
        }

        let description: String = item
            .description
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        cleaned.push(PresetCommand {
            name,
            command,
            args,
            description,
        });
    }
    Ok(cleaned)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExecutionClass { Shell, Preset, Git }

struct ExecutionLease {
    owner: String,
    class: ExecutionClass,
    flag: Weak<AtomicBool>,
}

pub(crate) struct Gateway {
    pub(crate) fs: FilesystemService,
    pub(crate) permission: PermissionLevel,
    pub(crate) allow_list_files: bool,
    pub(crate) shell_enabled: bool,
    pub(crate) shell_auto_approve: bool,
    workspace_root: Option<PathBuf>,
    pub(super) workspace_cancelled: Arc<AtomicBool>,
    executions: Vec<ExecutionLease>,
    pub(super) preset_slot: Arc<Mutex<()>>,
    pub(super) shell_slots: Arc<ShellConcurrencyGate>,
    pub(super) preset_tasks: PresetTasks,
    pub(crate) presets: Vec<PresetCommand>,
    pub(super) sessions: BTreeMap<String, rpc_dispatch::Session>,
    session_store: Option<PathBuf>,
    pub(crate) connection_evidence: super::connection_diagnostics::Evidence,
    pub(crate) tickets: BTreeMap<String, Ticket>,
    pub(crate) changes: VecDeque<FileChangeRecord>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileArgs {
    pub(super) path: String,
    #[serde(default)]
    pub(super) content: Option<String>,
    #[serde(default)]
    pub(super) expected_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ListArgs {
    #[serde(default)]
    pub(super) path: Option<String>,
    #[serde(default)]
    pub(super) max_depth: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReadArgs {
    pub(super) path: String,
    #[serde(default)]
    pub(super) start_line: Option<usize>,
    #[serde(default)]
    pub(super) end_line: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReadFilesArgs {
    #[serde(default)]
    pub(super) paths: Option<Vec<String>>,
    #[serde(default)]
    pub(super) ranges: Option<Vec<ReadArgs>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OutlineArgs {
    pub(super) path: String,
}


#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SearchArgs {
    pub(super) query: String,
    #[serde(default)]
    pub(super) path: Option<String>,
    #[serde(default)]
    pub(super) file_pattern: Option<String>,
    #[serde(default)]
    pub(super) case_insensitive: Option<bool>,
    #[serde(default)]
    pub(super) context_lines: Option<usize>,
    #[serde(default)]
    pub(super) files_only: Option<bool>,
    #[serde(default)]
    pub(super) max_results: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FindArgs {
    pub(super) pattern: String,
    #[serde(default)]
    pub(super) path: Option<String>,
    #[serde(default)]
    pub(super) max_results: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteArgs {
    pub(super) path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MoveArgs {
    pub(super) from: String,
    pub(super) to: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GitDiffArgs {
    #[serde(default)]
    pub(super) path: Option<String>,
    #[serde(default)]
    pub(super) staged: Option<bool>,
    #[serde(default)]
    pub(super) stat_only: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GitLogArgs {
    #[serde(default)]
    pub(super) limit: Option<usize>,
    #[serde(default)]
    pub(super) path: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WriteArgs {
    pub(super) path: String,
    pub(super) content: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditOp {
    pub(super) new_text: String,
    #[serde(default)]
    pub(super) old_text: Option<String>,
    #[serde(default)]
    pub(super) start_line: Option<usize>,
    #[serde(default)]
    pub(super) end_line: Option<usize>,
    #[serde(default)]
    pub(super) insert_after_line: Option<usize>,
    #[serde(default)]
    pub(super) replace_all: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditArgs {
    pub(super) path: String,
    #[serde(default)]
    pub(super) new_text: Option<String>,
    #[serde(default)]
    pub(super) old_text: Option<String>,
    #[serde(default)]
    pub(super) start_line: Option<usize>,
    #[serde(default)]
    pub(super) end_line: Option<usize>,
    #[serde(default)]
    pub(super) insert_after_line: Option<usize>,
    #[serde(default)]
    pub(super) replace_all: Option<bool>,
    #[serde(default)]
    pub(super) edits: Option<Vec<EditOp>>,
}

pub(crate) fn is_secret_path(rel_path: &str) -> bool {
    let lower = rel_path.trim().replace('\\', "/").to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').filter(|s| !s.is_empty()).collect();
    for seg in &segments {
        if matches!(
            *seg,
            ".git" | ".ssh" | ".aws" | ".gnupg" | ".kube" | ".docker" | ".npmrc" | ".netrc" | ".pypirc"
        ) {
            return true;
        }
    }
    let Some(file) = segments.last().copied() else {
        return false;
    };
    if (file == ".env" || file.starts_with(".env."))
        && !matches!(file, ".env.example" | ".env.sample" | ".env.template")
    {
        return true;
    }
    if matches!(
        file,
        "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "id_dsa"
            | "credentials.json"
            | "secrets.json"
            | "secret.json"
            | ".htpasswd"
            | "npmrc"
            | ".npmrc"
            | ".netrc"
    ) {
        return true;
    }
    if (file.starts_with("service-account") || file.contains("service_account"))
        && file.ends_with(".json")
    {
        return true;
    }
    if let Some(ext) = Path::new(file).extension().and_then(|s| s.to_str())
        && matches!(
            ext,
            "pem" | "key" | "p12" | "pfx" | "jks" | "keystore" | "kdbx" | "ppk"
        )
    {
        return true;
    }
    false
}

pub(super) fn has_valid_segments(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 400
        && name.split('/').all(|part| {
            !part.starts_with(['.', ' '])
                && !part.ends_with(['.', ' '])
                && !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_alphanumeric() || " ._+-".contains(c))
        })
}

pub(crate) fn valid_path(name: &str) -> bool {
    has_valid_segments(name)
        && !is_secret_path(name)
        && Path::new(name)
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| {
                let lower = s.to_ascii_lowercase();
                ALLOWED_EXTENSIONS.contains(&lower.as_str())
            })
}

pub(super) fn valid_dir_arg(raw: Option<&str>) -> Option<&str> {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() || trimmed == "." {
        return Some(".");
    }
    if has_valid_segments(trimmed) && !is_secret_path(trimmed) {
        Some(trimmed)
    } else {
        None
    }
}

pub(super) fn valid_text_with_limit(value: &str, max_bytes: usize) -> bool {
    value.len() <= max_bytes
        && !value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
}

pub(crate) fn valid_text(value: &str) -> bool {
    valid_text_with_limit(value, LIMIT)
}

pub(super) fn tool_result(value: Value, error: bool) -> Value {
    json!({"content":[{"type":"text","text":value.to_string()}],"isError":error})
}

pub(super) fn tool_error(message: &str) -> Value {
    tool_result(json!({"error":message}), true)
}

fn rpc_error(id: &Value, code: i64, message: &str) -> HttpReply {
    let mut reply=HttpReply::json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}));
    reply.protocol_error=true;
    reply
}

pub(super) fn rpc_ok(id: &Value, result: Value) -> HttpReply {
    let tool_error=result.get("isError").and_then(Value::as_bool);
    let mut reply=HttpReply::json(json!({"jsonrpc":"2.0","id":id,"result":result}));
    reply.tool_error=tool_error;
    reply
}


impl Gateway {
    #[cfg(test)]
    pub(crate) fn new(
        fs: FilesystemService,
        permission: PermissionLevel,
        allow_list_files: bool,
    ) -> Self {
        Self::with_session_store(fs, permission, allow_list_files, None)
    }

    pub(crate) fn with_session_store(
        fs: FilesystemService,
        permission: PermissionLevel,
        allow_list_files: bool,
        session_store: Option<PathBuf>,
    ) -> Self {
        let sessions = session_store
            .as_deref()
            .map(load_persisted_sessions)
            .unwrap_or_default();
        Self {
                            permission,
            fs,
            allow_list_files,
            shell_enabled: true,
            shell_auto_approve: false,
            workspace_root: None,
            workspace_cancelled: Arc::new(AtomicBool::new(false)),
            executions: Vec::new(),
            preset_slot: Arc::new(Mutex::new(())),
            shell_slots: Arc::new(ShellConcurrencyGate::new(MAX_CONCURRENT_SHELL_COMMANDS)),
            preset_tasks: PresetTasks::default(),
            presets: Vec::new(),
            sessions,
            session_store,
            connection_evidence: Default::default(),
            tickets: BTreeMap::new(),
            changes: VecDeque::new(),
        }
    }

    pub(super) fn context_workspace(&self) -> Option<super::context::Workspace> {
        Some(super::context::Workspace {
            fs: self.fs.clone(),
            root: self.workspace_root.clone()?,
            preset_names: self.presets.iter().map(|preset| preset.name.clone()).collect(),
            cancelled: Arc::clone(&self.workspace_cancelled),
            bridge_stopped: None,
        })
    }

    pub(crate) fn set_workspace_root(&mut self, root: PathBuf) {
        self.preset_tasks.change_workspace(&root);
        self.workspace_root = Some(root);
    }

    pub(super) fn configure_task_archive(&mut self, directory: PathBuf, identity: String) {
        if let Some(root)=&self.workspace_root {
            self.preset_tasks.configure_archive(super::task_archive::Store::new(directory, identity, root));
        }
    }

    pub(crate) fn set_presets(&mut self, presets: Vec<PresetCommand>) {
        if self.presets != presets {
            self.cancel_executions(Some(ExecutionClass::Preset),None);
            self.preset_tasks.cancel_preset_tasks();
        }
        self.presets = presets;
    }


    pub(crate) fn session_count(&self) -> usize { self.sessions.len() }

    pub(crate) fn persist_sessions(&self) {
        persist_sessions_to(self.session_store.as_deref(), &self.sessions);
    }

    fn execution_lease(&mut self, owner:&str, class:ExecutionClass) -> Arc<AtomicBool> {
        self.executions.retain(|lease|lease.flag.strong_count()>0);
        let flag=Arc::new(AtomicBool::new(self.workspace_cancelled.load(Ordering::Acquire)));
        self.executions.push(ExecutionLease{owner:owner.to_owned(),class,flag:Arc::downgrade(&flag)});
        flag
    }

    fn cancel_executions(&self,class:Option<ExecutionClass>,owner:Option<&str>) {
        for lease in &self.executions {
            if class.is_none_or(|kind|kind==lease.class) && owner.is_none_or(|id|id==lease.owner)
                && let Some(flag)=lease.flag.upgrade() {
                flag.store(true,Ordering::Release);
            }
        }
    }

    pub(crate) fn revoke_owner(&mut self,owner:&str) {
        self.cancel_executions(None,Some(owner));
        self.preset_tasks.cancel_owner(owner);
        self.tickets.retain(|_,ticket|ticket.owner!=owner);
        self.sessions.retain(|_,session|session.owner!=owner);
        self.persist_sessions();
    }

    pub(crate) fn set_permission(&mut self, permission: PermissionLevel) {
        // Only reductions invalidate existing execution authority. ReadOnly and
        // Approval are incomparable for file reads, so moving into either
        // from a different mode is conservatively a restriction.
        let restricted=permission!=self.permission && match permission {
            PermissionLevel::ReadOnly|PermissionLevel::Approval=>true,
            PermissionLevel::AutoRead=>self.permission==PermissionLevel::DirectReadWrite,
            PermissionLevel::DirectReadWrite=>false,
        };
        if restricted {
            self.stop_tasks();
            self.workspace_cancelled=Arc::new(AtomicBool::new(false));
            self.review_all(false);
            // Completed approval payloads may contain file contents; do not
            // keep old authority's result accessible after a restriction.
            self.tickets.clear();
        }
        self.permission=permission;
        if permission==PermissionLevel::ReadOnly {self.shell_enabled=false;}
        if permission!=PermissionLevel::DirectReadWrite {self.shell_auto_approve=false;}
    }

    pub(crate) fn set_shell_enabled(&mut self, enabled: bool) {
        let enabled=enabled && self.permission!=PermissionLevel::ReadOnly;
        self.shell_enabled=enabled;
        if !enabled {
            self.cancel_executions(Some(ExecutionClass::Shell),None);
            self.preset_tasks.cancel_shell_tasks();
            self.shell_auto_approve=false;
            for ticket in self.tickets.values_mut().filter(|ticket|
                ticket.preview.action=="shell" && ticket.result.is_none()) {
                ticket.result=Some(json!({"state":"rejected","message":"Shell execution is disabled"}));
                ticket.preview.before=None;
                ticket.preview.after=None;
                ticket.shell=None;
            }
        }
    }

    pub(crate) fn set_shell_auto_approve(&mut self, enabled: bool) {
        let enabled=enabled && self.shell_enabled && self.permission==PermissionLevel::DirectReadWrite;
        if self.shell_auto_approve && !enabled {
            // Stop existing Shell executions; pending manual requests stay
            // pending. Changing this switch never authorizes a pending request.
            self.cancel_executions(Some(ExecutionClass::Shell),None);
            self.preset_tasks.cancel_running_shell_tasks();
        }
        self.shell_auto_approve=enabled;
    }

    pub(crate) fn fail_running_shell_ticket(&mut self, id: &str, message: &str) {
        if let Some(ticket) = self.tickets.get_mut(id) {
            ticket.result = Some(json!({"state":"failed","message":message}));
        }
    }

    pub(crate) fn stop_tasks(&self) {
        self.workspace_cancelled.store(true, Ordering::Release);
        self.cancel_executions(None,None);
        self.preset_tasks.cancel_active_workspace();
    }

    pub(crate) fn set_workspace(&mut self, fs: FilesystemService) {
        self.stop_tasks();
        self.preset_tasks.cancel_and_clear();
        self.workspace_cancelled = Arc::new(AtomicBool::new(false));
        self.fs = fs;
        self.tickets.clear();
        self.changes.clear();
    }

    pub(crate) fn expire(&mut self) {
        let now = now_unix_ms();
        let before = self.sessions.len();
        self.sessions
            .retain(|_, s| now.saturating_sub(s.last_used_ms) < SESSION_TTL_MS);
        if self.sessions.len() != before {
            self.persist_sessions();
        }
        for (id, ticket) in &mut self.tickets {
            if ticket.async_task && ticket.result.is_none() {
                if ticket.issued.elapsed() >= TTL {
                    let _=self.preset_tasks.cancel_local(id);
                }
                if !self.preset_tasks.awaiting_approval(id) {
                    ticket.result=Some(json!({"state":"cancelled","task_id":id}));
                    ticket.preview.after=None;
                    ticket.shell=None;
                }
            }
        }
        self.tickets.retain(|_, t| t.issued.elapsed() < TTL);
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.workspace_cancelled.store(true, Ordering::Release);
        self.preset_tasks.cancel_and_clear();
    }
}


