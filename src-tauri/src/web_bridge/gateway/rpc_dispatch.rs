use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, sync::Arc, time::Duration};

use crate::http_request::HttpRequest;
use super::super::{
    HttpReply, loopback::GPT_CHAT_PRINCIPAL,
    oauth::{now_unix_ms, sha256_hex},
    tasks,
};
use super::{
    command_exec::{CommandKind, DeferredCommand, RpcDispatch, git_command, resolve_powershell},
    rpc_error, rpc_ok, tool_error, tool_result,
    tools_schema::tools,
};

const SESSION_TOUCH_PERSIST_MS: u64 = 60_000;
const MAX_SESSION_ID_LEN: usize = 256;
const MAX_SESSIONS: usize = 128;
pub(super) const MAX_SHELL_COMMAND_BYTES: usize = 4096;
const DEFAULT_SHELL_TIMEOUT_SECS: u64 = 60;
pub(super) const MIN_SHELL_TIMEOUT_SECS: u64 = 5;
pub(super) const MAX_SHELL_TIMEOUT_SECS: u64 = 120;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Session {
    pub(super) owner: String,
    pub(super) last_used_ms: u64,
    pub(super) version: String,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct PersistedSessions {
    pub(super) sessions: BTreeMap<String, Session>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RunPresetArgs {
    pub(super) name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RunPowershellArgs {
    pub(super) command: String,
    #[serde(default)]
    pub(super) cwd: Option<String>,
    #[serde(default)]
    pub(super) timeout_sec: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartPowershellTaskArgs {
    command: String,
    cwd: Option<String>,
    timeout_sec: Option<u64>,
    request_key: String,
}

pub(super) fn normalize_protocol_version(raw: Option<&str>) -> &'static str {
    match raw {
        Some("2024-11-05") => "2024-11-05",
        Some("2025-03-26") => "2025-03-26",
        Some("2025-06-18") => "2025-06-18",
        _ => "2025-11-25",
    }
}

pub(super) fn load_persisted_sessions(path: &Path) -> BTreeMap<String, Session> {
    let Ok(bytes) = fs::read(path) else {
        return BTreeMap::new();
    };
    let Ok(parsed) = serde_json::from_slice::<PersistedSessions>(&bytes) else {
        return BTreeMap::new();
    };
    let now = now_unix_ms();
    let mut sessions: BTreeMap<String, Session> = parsed
        .sessions
        .into_iter()
        .filter(|(hash, s)| {
            hash.len() == 64
                && !s.owner.is_empty()
                && now.saturating_sub(s.last_used_ms) < super::SESSION_TTL_MS
        })
        .collect();
    while sessions.len() > MAX_SESSIONS {
        let Some(oldest) = sessions
            .iter()
            .min_by_key(|(_, s)| s.last_used_ms)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        sessions.remove(&oldest);
    }
    sessions
}

pub(super) fn persist_sessions_to(path: Option<&Path>, sessions: &BTreeMap<String, Session>) {
    let Some(path) = path else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let payload = PersistedSessions {
        sessions: sessions.clone(),
    };
    let Ok(bytes) = serde_json::to_vec_pretty(&payload) else {
        return;
    };
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("gemini-web-sessions.json");
    let tmp = parent.join(format!("{file_name}.tmp.{}", std::process::id()));
    if fs::write(&tmp, &bytes).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
    let _ = fs::remove_file(&tmp);
}

pub(super) fn evict_oldest_session_if_full(sessions: &mut BTreeMap<String, Session>) {
    while sessions.len() >= MAX_SESSIONS {
        let oldest = sessions
            .iter()
            .min_by_key(|(_, s)| s.last_used_ms)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => {
                sessions.remove(&k);
            }
            None => break,
        }
    }
}

impl super::Gateway {
    pub(super) fn prepare_shell_command(&self, args: &Value) -> Result<super::ShellCommand, &'static str> {
        let parsed = serde_json::from_value::<RunPowershellArgs>(args.clone())
            .map_err(|_| "Invalid run_powershell arguments")?;
        self.prepare_shell_values(parsed.command,parsed.cwd.as_deref(),parsed.timeout_sec.unwrap_or(DEFAULT_SHELL_TIMEOUT_SECS),MAX_SHELL_TIMEOUT_SECS)
    }

    fn prepare_shell_values(&self, command:String, cwd:Option<&str>, secs:u64, max:u64) -> Result<super::ShellCommand,&'static str> {
        let trimmed = command.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_SHELL_COMMAND_BYTES
            || trimmed.contains('\0')
        {
            return Err("PowerShell command must be non-empty UTF-8 up to 4 KiB without NUL bytes");
        }
        if !(MIN_SHELL_TIMEOUT_SECS..=max).contains(&secs) {
            return Err("timeout_sec outside allowed range");
        }
        let root = self
            .workspace_root
            .as_deref()
            .ok_or("Workspace root is unavailable")?;
        let (cwd_display, cwd_path) =
            super::command_exec::resolve_workspace_cwd(root, cwd)?;
        Ok(super::ShellCommand {
            command,
            cwd_display,
            cwd_path,
            timeout: Duration::from_secs(secs),
        })
    }

    fn start_powershell_task(&mut self, owner:&str, args:&Value, on_new_ticket:&dyn Fn(&str), on_log:&dyn Fn(&str)) -> Result<Value,String> {
        if !self.shell_enabled || self.permission==super::PermissionLevel::ReadOnly {
            return Err("Shell execution is disabled".into());
        }
        let parsed:StartPowershellTaskArgs=serde_json::from_value(args.clone()).map_err(|_|"Invalid start_powershell_task arguments")?;
        let key=parsed.request_key.trim();
        if key.is_empty() || key.len()>128 || key.chars().any(char::is_control) {return Err("Invalid request_key".into());}
        let timeout=parsed.timeout_sec.unwrap_or(600);
        let shell=self.prepare_shell_values(parsed.command,parsed.cwd.as_deref(),timeout,tasks::MAX_TIMEOUT_SECS)?;
        let fingerprint=sha256_hex(&json!({"kind":"powershell","command":shell.command,"cwd":shell.cwd_path,"timeout":timeout}).to_string());
        if let Some(value)=self.preset_tasks.shell_retry(owner,key,&fingerprint)? {return Ok(value);}
        let awaiting=!(self.permission==super::PermissionLevel::DirectReadWrite && self.shell_auto_approve);
        if awaiting && (self.tickets.len()>=32 || self.tickets.values().filter(|t|t.result.is_none()).count()>=16) {
            return Err("Approval queue busy; finish current requests before retrying".into());
        }
        let (value,created)=self.preset_tasks.reserve_shell(owner,key,&fingerprint,timeout,awaiting,&self.workspace_cancelled)?;
        if !created {return Ok(value);}
        let id=value["task_id"].as_str().ok_or("Task ID missing")?.to_owned();
        if awaiting {
            let created_at_ms=now_unix_ms();
            let preview=super::Preview {
                id:id.clone(),action:"shell",path:shell.cwd_display.clone(),before:None,
                after:Some(shell.command.clone()),created_at_ms,
                expires_at_ms:created_at_ms.saturating_add(super::TTL.as_secs()*1000),
            };
            self.tickets.insert(id.clone(),super::Ticket{
                owner:owner.into(),issued:std::time::Instant::now(),preview,sha:None,
                shell:Some(shell),async_task:true,result:None,
            });
            on_log("待审批异步 PowerShell 任务");
            on_new_ticket(&id);
            Ok(value)
        } else {
            self.preset_tasks.launch_shell(owner,&id,shell,Arc::clone(&self.workspace_cancelled),Arc::clone(&self.shell_slots))
        }
    }

    pub(crate) fn rpc(
        &mut self,
        req: &HttpRequest,
        owner: &str,
        on_new_ticket: &dyn Fn(&str),
        on_log: &dyn Fn(&str),
    ) -> RpcDispatch {
        self.expire();
        if req.method == "GET" {
            return RpcDispatch::Reply(HttpReply::method_not_allowed("POST, DELETE"));
        }
        let Ok(session) = req.unique_header("Mcp-Session-Id") else {
            return RpcDispatch::Reply(HttpReply::empty("400 Bad Request"));
        };
        let Ok(protocol) = req.unique_header("MCP-Protocol-Version") else {
            return RpcDispatch::Reply(HttpReply::empty("400 Bad Request"));
        };
        if req.method == "POST"
            && req
                .unique_header("Content-Type")
                .ok()
                .flatten()
                .and_then(|s| s.split(';').next())
                .is_none_or(|s| !s.trim().eq_ignore_ascii_case("application/json"))
        {
            return RpcDispatch::Reply(HttpReply::empty("415 Unsupported Media Type"));
        }
        let request: Value = if req.method == "POST" {
            match serde_json::from_slice(&req.body) {
                Ok(msg) => msg,
                Err(_) => return RpcDispatch::Reply(rpc_error(&Value::Null, -32700, "Parse error")),
            }
        } else {
            Value::Null
        };
        let id = &request["id"];
        let method = request["method"].as_str().unwrap_or("");
        if req.method == "POST"
            && (request["jsonrpc"] != "2.0"
                || method.is_empty()
                || (!id.is_null() && !id.is_string() && !id.is_i64() && !id.is_u64()))
        {
            return RpcDispatch::Reply(rpc_error(&Value::Null, -32600, "Invalid request"));
        }
        if req.method == "POST" && method == "initialize" {
            if id.is_null()
                || session.is_some()
                || request["params"]["protocolVersion"].as_str().is_none()
            {
                return RpcDispatch::Reply(rpc_error(id, -32602, "Invalid initialization"));
            }
            evict_oldest_session_if_full(&mut self.sessions);
            let session_id = crate::security::random_prefixed_id("gb-session-");
            let session_hash = sha256_hex(&session_id);
            let version = normalize_protocol_version(request["params"]["protocolVersion"].as_str());
            self.sessions.insert(
                session_hash,
                Session {
                    owner: owner.into(),
                    last_used_ms: now_unix_ms(),
                    version: version.to_owned(),
                },
            );
            self.persist_sessions();
            super::super::connection_diagnostics::update(&self.connection_evidence,|o|o.valid_session());
            on_log("建立新的 MCP 会话");
            let base_instructions = match self.permission {
                super::PermissionLevel::ReadOnly => "Only read authorized workspace files. Writes and command execution are disabled.",
                super::PermissionLevel::Approval => {
                    "Request a text file operation, ask the user to approve locally, and check its request_id. Only report a change after state applied."
                }
                super::PermissionLevel::AutoRead => {
                    "You can directly read non-secret workspace files. For file creation or edits, propose changes and ask the user to approve locally."
                }
                super::PermissionLevel::DirectReadWrite => {
                    "You can directly read, write, and edit non-secret UTF-8 workspace files (up to 256 KiB). Every mutation is recorded locally with 1-click Undo."
                }
            };
            let effective_shell_auto = self.shell_enabled
                && self.permission == super::PermissionLevel::DirectReadWrite
                && self.shell_auto_approve;
            let instructions = if effective_shell_auto {
                if resolve_powershell().is_pwsh {
                    format!("{base_instructions} Direct PowerShell (pwsh) is enabled: combine read-only discovery, search, git, and test steps into concise filtered commands; keep code edits on dedicated file tools for 1-click Undo.")
                } else {
                    format!("{base_instructions} Direct Windows PowerShell 5.1 is enabled: combine read-only discovery, search, git, and test steps into concise filtered commands (avoid '&&'; chain with ';' or '; if ($LASTEXITCODE -eq 0) {{ ... }}'); keep code edits on dedicated file tools for 1-click Undo.")
                }
            } else {
                base_instructions.to_owned()
            };
            let mut reply = rpc_ok(
                id,
                json!({
                    "protocolVersion":version,
                    "capabilities":{"tools":{}},
                    "serverInfo":{"name":"webridge","version":"0.3.0"},
                    "instructions": instructions
                }),
            );
            reply.session = Some(session_id);
            return RpcDispatch::Reply(reply);
        }
        let Some(key) = session else {
            return RpcDispatch::Reply(HttpReply::empty("400 Bad Request"));
        };
        let key = key.trim();
        if key.is_empty() || key.len() > MAX_SESSION_ID_LEN {
            return RpcDispatch::Reply(HttpReply::empty("400 Bad Request"));
        }
        let session_hash = sha256_hex(key);
        let now = now_unix_ms();
        let mut should_persist = false;
        if let Some(s) = self.sessions.get_mut(&session_hash) {
            if s.owner != owner {
                return RpcDispatch::Reply(HttpReply::empty("404 Not Found"));
            }
            if protocol.is_some_and(|v| v != s.version) {
                return RpcDispatch::Reply(HttpReply::empty("400 Bad Request"));
            }
            if now.saturating_sub(s.last_used_ms) >= SESSION_TOUCH_PERSIST_MS {
                should_persist = true;
            }
            s.last_used_ms = now;
            super::super::connection_diagnostics::update(&self.connection_evidence,|o|o.valid_session());
        } else {
            if owner == GPT_CHAT_PRINCIPAL && req.method == "POST" {
                on_log("GPT Chat MCP 会话已失效（HTTP 404）：请在 ChatGPT 重新连接现有应用并刷新工具列表");
            }
            return RpcDispatch::Reply(HttpReply::empty("404 Not Found"));
        }
        if req.method == "DELETE" {
            self.sessions.remove(&session_hash);
            self.persist_sessions();
            self.expire();
            on_log("MCP 会话已关闭");
            return RpcDispatch::Reply(HttpReply::empty("204 No Content"));
        }
        if should_persist {
            self.persist_sessions();
        }
        if req.method != "POST" {
            return RpcDispatch::Reply(HttpReply::method_not_allowed("POST, DELETE"));
        }
        if id.is_null() {
            return RpcDispatch::Reply(HttpReply::empty("202 Accepted"));
        }
        let reply = match method {
            "ping" => rpc_ok(id, json!({})),
            "tools/list" => {
                super::super::connection_diagnostics::update(&self.connection_evidence,|o|o.catalog());
                let mut catalog = tools(
                    self.permission,
                    self.allow_list_files,
                    self.shell_enabled,
                    self.shell_auto_approve,
                    &self.presets,
                    self.preset_tasks.has_tasks(),
                );
                if owner == GPT_CHAT_PRINCIPAL {
                    append_gpt_read_tools(&mut catalog, self.allow_list_files);
                }
                rpc_ok(id, catalog)
            }
            "tools/call" => {
                let params = &request["params"];
                let name = params["name"].as_str().unwrap_or("");
                if owner == GPT_CHAT_PRINCIPAL && matches!(name, "workspace_context" | "filesystem") {
                    let result = self.gpt_read_tool(name, &params["arguments"]);
                    on_log(&format!("MCP 工具调用: {name}"));
                    return RpcDispatch::Reply(rpc_ok(id, result));
                }
                if self.permission == super::PermissionLevel::ReadOnly && !matches!(name,
                    "list_workspace_files" | "read_file" | "read_files" | "file_outline" |
                    "search_files" | "find_files" | "git_status" | "git_diff" | "git_log") {
                    return RpcDispatch::Reply(rpc_ok(id, tool_error("Read-only channel")));
                }
                if name == "run_powershell" && !self.shell_enabled {
                    return RpcDispatch::Reply(rpc_ok(
                        id,
                        tool_error("Shell execution is disabled"),
                    ));
                }
                if name=="start_powershell_task" {
                    let result=self.start_powershell_task(owner,&params["arguments"],on_new_ticket,on_log);
                    on_log("MCP 工具调用: start_powershell_task");
                    return RpcDispatch::Reply(rpc_ok(id,match result {
                        Ok(value)=>tool_result(value,false), Err(error)=>tool_error(&error),
                    }));
                }
                if tasks::is_task_tool(name) {
                    let result = self.preset_tasks.call(
                        owner, name, &params["arguments"], tasks::TaskContext {
                            presets: &self.presets,
                            root: self.workspace_root.as_deref(),
                            workspace_cancelled: &self.workspace_cancelled,
                            slot: &self.preset_slot,
                        },
                    );
                    on_log(&format!("MCP 工具调用: {name}"));
                    return RpcDispatch::Reply(rpc_ok(id, match result {
                        Ok(value) => tool_result(value, false),
                        Err(error) => tool_error(&error),
                    }));
                }
                let effective_shell_auto = self.shell_enabled
                    && self.permission == super::PermissionLevel::DirectReadWrite
                    && self.shell_auto_approve;
                if matches!(name, "run_preset" | "git_status" | "git_diff" | "git_log")
                    || (name == "run_powershell" && effective_shell_auto)
                {
                    return match self.prepare_command(owner,id, name, &params["arguments"]) {
                        Ok(command) => RpcDispatch::Command(command),
                        Err(message) => RpcDispatch::Reply(rpc_ok(id, tool_error(message))),
                    };
                }
                rpc_ok(id, self.call(owner, params, on_new_ticket, on_log))
            }
            _ => rpc_error(id, -32601, "Method not found"),
        };
        RpcDispatch::Reply(reply)
    }

    fn gpt_read_tool(&self, name: &str, args: &Value) -> Value {
        if name == "workspace_context" {
            if !args.is_null() && !args.as_object().is_some_and(|object| {
                object.keys().all(|key| key == "detail")
                    && object.get("detail").is_none_or(|value| matches!(value.as_str(), Some("compact" | "full")))
            }) {
                return tool_error("Invalid workspace_context arguments");
            }
            return tool_result(json!({
                "workspace": {"path": ".", "ready": self.workspace_root.is_some()},
                "capabilities": {"filesystem_list": self.allow_list_files},
            }), false);
        }
        let Ok(args) = serde_json::from_value::<GptListArgs>(args.clone()) else {
            return tool_error("filesystem supports only bounded directory listing on this bridge");
        };
        if args.action != "list" || args.max_depth.is_some_and(|depth| !(1..=4).contains(&depth))
            || args.max_entries.is_some_and(|count| !(1..=1000).contains(&count)) {
            return tool_error("Invalid filesystem list arguments");
        }
        let depth = if args.recursive { args.max_depth.unwrap_or(2) } else { 1 };
        self.list_files_bounded(&json!({"path": args.path, "max_depth": depth}), args.max_entries)
    }

    fn prepare_command(
        &mut self,
        owner: &str,
        id: &Value,
        name: &str,
        args: &Value,
    ) -> Result<DeferredCommand, &'static str> {
        let kind = match name {
            "run_preset" => {
                if self.presets.is_empty() {
                    return Err("No allowlisted presets are configured");
                }
                let parsed = serde_json::from_value::<RunPresetArgs>(args.clone())
                    .map_err(|_| "Invalid run_preset arguments")?;
                let preset = self
                    .presets
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(parsed.name.trim()))
                    .ok_or("Preset not found in allowlist")?;
                CommandKind::Preset(preset.clone(), Arc::clone(&self.preset_slot))
            }
            "run_powershell" => {
                let shell = self.prepare_shell_command(args)?;
                CommandKind::Shell(shell, Arc::clone(&self.shell_slots))
            }
            _ => {
                if self.permission == super::PermissionLevel::Approval {
                    return Err(match name {
                        "git_status" => "Direct git_status is disabled in Approval mode",
                        "git_diff" => "Direct git_diff is disabled in Approval mode",
                        _ => "Direct git_log is disabled in Approval mode",
                    });
                }
                CommandKind::Git(git_command(name, args)?)
            }
        };
        let class=match &kind {CommandKind::Git(_)=>super::ExecutionClass::Git,CommandKind::Preset(..)=>super::ExecutionClass::Preset,CommandKind::Shell(..)=>super::ExecutionClass::Shell};
        let cancelled=self.execution_lease(owner,class);
        Ok(DeferredCommand {
            id: id.clone(),
            root: self
                .workspace_root
                .clone()
                .ok_or("Workspace root is unavailable")?,
            cancelled,
            kind,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GptListArgs {
    action: String,
    path: Option<String>,
    #[serde(default)]
    recursive: bool,
    max_depth: Option<usize>,
    max_entries: Option<usize>,
}

fn append_gpt_read_tools(catalog: &mut Value, allow_list: bool) {
    let Some(tools) = catalog["tools"].as_array_mut() else { return; };
    tools.push(json!({
        "name": "workspace_context",
        "description": "Return the GPT Chat workspace availability and directory listing capability.",
        "inputSchema": {"type":"object", "properties":{"detail":{"enum":["compact","full"]}}, "additionalProperties":false},
        "annotations": {"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false}
    }));
    if allow_list {
        tools.push(json!({
            "name":"filesystem",
            "description":"List files and directories within the current workspace. Only action list is supported.",
            "inputSchema":{"type":"object","properties":{
                "action":{"enum":["list"]}, "path":{"type":"string"}, "recursive":{"type":"boolean"},
                "max_depth":{"type":"integer","minimum":1,"maximum":4}, "max_entries":{"type":"integer","minimum":1,"maximum":1000}
            },"required":["action"],"additionalProperties":false},
            "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false}
        }));
    }
}
