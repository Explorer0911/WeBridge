use serde_json::{Value, json};
use std::{sync::Arc, time::Instant};

use crate::filesystem::service::FilesystemError;

use super::{
    FileArgs, FileChangeRecord, Gateway, MAX_UNDO_BYTES, MAX_UNDO_RECORDS, PermissionLevel,
    Preview, TTL, Ticket,
    command_exec::{ApprovedShellJob, shell_log_summary},
    file_ops::ensure_parent_dirs,
    tool_error, tool_result, valid_path, valid_text,
};
use super::super::oauth::{now_unix_ms, sha256_hex};

pub(crate) enum ReviewOutcome {
    Immediate(&'static str),
    RunShell(ApprovedShellJob),
}

impl Gateway {
    pub(super) fn record_change(
        &mut self,
        action: &'static str,
        path: &str,
        before: Option<String>,
        after: String,
    ) {
        let after_sha256 = sha256_hex(&after);
        self.changes.push_front(FileChangeRecord {
            id: crate::security::random_prefixed_id("gb-chg-"),
            action,
            path: path.to_owned(),
            before,
            after,
            after_sha256,
            created_at_ms: now_unix_ms(),
            reverted: false,
        });
        while self.changes.len() > MAX_UNDO_RECORDS {
            self.changes.pop_back();
        }
        loop {
            let total: usize = self
                .changes
                .iter()
                .map(|c| c.before.as_ref().map_or(0, String::len) + c.after.len())
                .sum();
            if total <= MAX_UNDO_BYTES || self.changes.len() <= 1 {
                break;
            }
            self.changes.pop_back();
        }
    }

    pub(crate) fn revert_change(&mut self, id: &str) -> Result<String, String> {
        let idx = self
            .changes
            .iter()
            .position(|c| c.id == id)
            .ok_or("未找到该变更记录")?;
        if self.changes[idx].reverted {
            return Err("该变更已撤销".into());
        }
        let action = self.changes[idx].action;
        let path = self.changes[idx].path.clone();
        let after_sha256 = self.changes[idx].after_sha256.clone();
        let before = self.changes[idx].before.clone();

        let res = match (action, before) {
            ("delete", Some(prev)) => {
                if ensure_parent_dirs(&self.fs, &path).is_err() {
                    Err(FilesystemError::Io)
                } else {
                    self.fs.create_file_for_edit(&path, prev.as_bytes())
                }
            }
            (_, Some(prev)) => self
                .fs
                .replace_file_if_sha256(&path, &after_sha256, prev.as_bytes()),
            (_, None) => self.fs.delete_file_if_sha256(&path, &after_sha256),
        };
        match res {
            Ok(()) => {
                self.changes[idx].reverted = true;
                Ok(format!("已撤销对 {path} 的修改"))
            }
            Err(FilesystemError::FileChanged) => {
                Err(format!("{path} 在修改后又被其他操作改动，无法安全撤销"))
            }
            Err(_) => Err(format!("无法撤销 {path} 的修改")),
        }
    }

    pub(super) fn call(
        &mut self,
        owner: &str,
        params: &Value,
        on_new_ticket: &dyn Fn(&str),
        on_log: &dyn Fn(&str),
    ) -> Value {
        let args = &params["arguments"];
        let kind = params["name"].as_str().unwrap_or("");
        if kind == "check_file_request" {
            let Some(id) = args["request_id"].as_str() else {
                return tool_error("Missing request_id");
            };
            return match self.tickets.get(id).filter(|t| t.owner == owner) {
                Some(t) if t.async_task => match self.preset_tasks.shell_snapshot(owner,id) {
                    Ok(value)=>tool_result(value,false),
                    Err(error)=>tool_error(&error),
                },
                Some(t) => tool_result(
                    t.result
                        .clone()
                        .unwrap_or_else(|| json!({"state":"pending","request_id":id})),
                    false,
                ),
                None => tool_error("Unknown or expired request"),
            };
        }
        if kind == "list_workspace_files" {
            on_log("MCP 工具调用: list_workspace_files");
            return self.list_files(args);
        }
        if kind == "read_file" {
            if self.permission == PermissionLevel::Approval {
                return tool_error("Direct read_file is disabled in Approval mode");
            }
            return self.read_file_direct(args, on_log);
        }
        if kind == "read_files" {
            if self.permission == PermissionLevel::Approval {
                return tool_error("Direct read_files is disabled in Approval mode");
            }
            return self.read_files_direct(args, on_log);
        }
        if kind == "file_outline" {
            if self.permission == PermissionLevel::Approval {
                return tool_error("Direct file_outline is disabled in Approval mode");
            }
            return self.file_outline_direct(args, on_log);
        }
        if kind == "search_files" {
            if self.permission == PermissionLevel::Approval {
                return tool_error("Direct search_files is disabled in Approval mode");
            }
            return self.search_files_direct(args, on_log);
        }
        if kind == "find_files" {
            if self.permission == PermissionLevel::Approval {
                return tool_error("Direct find_files is disabled in Approval mode");
            }
            return self.find_files_direct(args, on_log);
        }
        if kind == "write_file" {
            if self.permission != PermissionLevel::DirectReadWrite {
                return tool_error("Direct write_file requires DirectReadWrite mode");
            }
            return self.write_file_direct(args, on_log);
        }
        if kind == "edit_file" {
            if self.permission != PermissionLevel::DirectReadWrite {
                return tool_error("Direct edit_file requires DirectReadWrite mode");
            }
            return self.edit_file_direct(args, on_log);
        }
        if kind == "delete_file" {
            if self.permission != PermissionLevel::DirectReadWrite {
                return tool_error("Direct delete_file requires DirectReadWrite mode");
            }
            return self.delete_file_direct(args, on_log);
        }
        if kind == "move_file" {
            if self.permission != PermissionLevel::DirectReadWrite {
                return tool_error("Direct move_file requires DirectReadWrite mode");
            }
            return self.move_file_direct(args, on_log);
        }
        if kind == "run_powershell" {
            let shell = match self.prepare_shell_command(args) {
                Ok(shell) => shell,
                Err(message) => return tool_error(message),
            };
            if self.tickets.len() >= 32
                || self.tickets.values().filter(|t| t.result.is_none()).count() >= 16
            {
                return tool_error("Approval queue busy; finish current requests before retrying");
            }
            let id = crate::security::random_prefixed_id("gb-cmd-");
            let created_at_ms = now_unix_ms();
            let expires_at_ms = created_at_ms.saturating_add(TTL.as_secs() * 1000);
            let summary = shell_log_summary(&shell.command);
            let preview = Preview {
                id: id.clone(),
                action: "shell",
                path: shell.cwd_display.clone(),
                before: None,
                after: Some(shell.command.clone()),
                created_at_ms,
                expires_at_ms,
            };
            self.tickets.insert(
                id.clone(),
                Ticket {
                    owner: owner.into(),
                    issued: Instant::now(),
                    preview,
                    sha: None,
                    shell: Some(shell),
                    async_task: false,
                    result: None,
                },
            );
            on_log(&format!("待审批 PowerShell 命令: {summary}"));
            on_new_ticket(&id);
            return tool_result(
                json!({"state":"pending","request_id":id,"instruction":"Approve in WeBridge, then check this request with check_file_request."}),
                false,
            );
        }
        let Ok(args) = serde_json::from_value::<FileArgs>(args.clone()) else {
            return tool_error("Invalid file arguments");
        };
        if !valid_path(&args.path) || args.content.as_deref().is_some_and(|s| !valid_text(s)) {
            return tool_error(
                "Only approved relative UTF-8 text files up to 256 KiB are supported",
            );
        }
        let action = match (kind, args.content.is_some(), args.expected_sha256.is_some()) {
            ("request_file_read", false, false) => "read",
            ("request_file_create", true, false) => "create",
            ("request_file_replace", true, true) => "replace",
            _ => return tool_error("Unknown tool or unexpected arguments"),
        };

        let (before, sha) = if action == "create" {
            if self.fs.validate_new_file_path(&args.path).is_err() {
                return tool_error("Cannot create this file");
            }
            (None, None)
        } else {
            let Some(text) = self.read_utf8_text(&args.path) else {
                return tool_error("File is unavailable or unsupported");
            };
            let sha = sha256_hex(&text);
            if action == "replace" && args.expected_sha256.as_deref() != Some(sha.as_str()) {
                return tool_error("File changed; request a new read before replacing");
            }
            (Some(text), Some(sha))
        };

        // Honor live permission mode even when Gemini calls legacy request_file_* tools.
        if action == "read" && self.permission != PermissionLevel::Approval {
            on_log(&format!("自动允许读取: {}", args.path));
            return tool_result(
                json!({"state":"approved","path":args.path,"content":before,"sha256":sha}),
                false,
            );
        }
        if action == "create" && self.permission == PermissionLevel::DirectReadWrite {
            let content = args.content.unwrap_or_default();
            if self
                .fs
                .create_file_for_edit(&args.path, content.as_bytes())
                .is_err()
            {
                return tool_error("Cannot create this file");
            }
            self.record_change("create", &args.path, None, content);
            on_log(&format!("直接创建文件: {}", args.path));
            return tool_result(json!({"state":"applied","path":args.path}), false);
        }
        if action == "replace" && self.permission == PermissionLevel::DirectReadWrite {
            let content = args.content.unwrap_or_default();
            if self
                .fs
                .replace_file_if_sha256(&args.path, sha.as_deref().unwrap_or(""), content.as_bytes())
                .is_err()
            {
                return tool_error("File changed or could not be written");
            }
            self.record_change("replace", &args.path, before, content);
            on_log(&format!("直接替换文件: {}", args.path));
            return tool_result(json!({"state":"applied","path":args.path}), false);
        }

        if self.tickets.len() >= 32
            || self.tickets.values().filter(|t| t.result.is_none()).count() >= 16
        {
            return tool_error("Approval queue busy; finish current requests before retrying");
        }
        let id = crate::security::random_prefixed_id("gb-file-");
        let created_at_ms = now_unix_ms();
        let expires_at_ms = created_at_ms.saturating_add(TTL.as_secs() * 1000);
        let preview = Preview {
            id: id.clone(),
            action,
            path: args.path.clone(),
            before,
            after: args.content,
            created_at_ms,
            expires_at_ms,
        };
        self.tickets.insert(
            id.clone(),
            Ticket {
                owner: owner.into(),
                issued: Instant::now(),
                preview,
                sha,
                shell: None,
                async_task: false,
                result: None,
            },
        );
        on_log(&format!("待审批文件操作 ({action}): {}", args.path));
        on_new_ticket(&id);
        tool_result(
            json!({"state":"pending","request_id":id,"instruction":"Approve in WeBridge, then check this request."}),
            false,
        )
    }

    #[cfg(test)]
    pub(crate) fn review(&mut self, id: &str, approve: bool) -> Result<&'static str, String> {
        match self.review_ticket(id, approve)? {
            ReviewOutcome::Immediate(msg) => Ok(msg),
            ReviewOutcome::RunShell(_) => Err("请使用后台执行方法运行已批准命令".into()),
        }
    }

    pub(crate) fn review_ticket(&mut self, id: &str, approve: bool) -> Result<ReviewOutcome, String> {
        self.expire();
        if self.tickets.get(id).is_some_and(|t|t.async_task) {
            return self.review_async_shell(id,approve);
        }
        let (action, path, before, after, sha, shell) = {
            let t = self
                .tickets
                .get_mut(id)
                .filter(|t| t.result.is_none())
                .ok_or("此请求已处理或过期")?;
            if !approve {
                t.result = Some(json!({"state":"rejected"}));
                t.preview.before = None;
                t.preview.after = None;
                t.shell = None;
                return Ok(ReviewOutcome::Immediate("已拒绝"));
            }
            if t.preview.action == "shell" {
                let shell = t.shell.take().ok_or("待执行命令上下文已失效")?;
                let owner=t.owner.clone();
                if !self.shell_enabled || self.permission==PermissionLevel::ReadOnly || self.workspace_cancelled.load(std::sync::atomic::Ordering::Acquire)
                    || !self.workspace_root.as_deref().is_some_and(|root|super::command_exec::resolve_workspace_cwd(root,Some(&shell.cwd_display)).is_ok_and(|(_,path)|path==shell.cwd_path)) {
                    t.result=Some(json!({"state":"rejected","message":"Execution authority or working directory changed"}));
                    t.preview.before=None;t.preview.after=None;
                    return Ok(ReviewOutcome::Immediate("已拒绝"));
                }
                t.result = Some(json!({
                    "state": "running",
                    "request_id": id,
                    "cwd": shell.cwd_display,
                }));
                t.preview.before = None;
                t.preview.after = None;
                return Ok(ReviewOutcome::RunShell(ApprovedShellJob {
                    id: id.to_owned(),
                    shell,
                    cancelled: self.execution_lease(&owner,super::ExecutionClass::Shell),
                    slots: Arc::clone(&self.shell_slots),
                }));
            }
            (
                t.preview.action,
                t.preview.path.clone(),
                t.preview.before.clone(),
                t.preview.after.clone(),
                t.sha.clone(),
                t.shell.take(),
            )
        };
        drop(shell);

        let result = match action {
            "read" => Some(json!({"state":"approved","path":path,"content":before,"sha256":sha})),
            "create" => {
                let content = after.clone().unwrap_or_default();
                self.fs
                    .create_file_for_edit(&path, content.as_bytes())
                    .ok()
                    .map(|_| {
                        self.record_change("create", &path, None, content);
                        json!({"state":"applied","path":path})
                    })
            }
            "replace" => {
                let content = after.clone().unwrap_or_default();
                self.fs
                    .replace_file_if_sha256(&path, sha.as_deref().unwrap_or(""), content.as_bytes())
                    .ok()
                    .map(|_| {
                        self.record_change("replace", &path, before, content);
                        json!({"state":"applied","path":path})
                    })
            }
            _ => None,
        };
        let success = result.is_some();
        if let Some(t) = self.tickets.get_mut(id) {
            t.result = Some(result.unwrap_or_else(
                || json!({"state":"failed","message":"File changed or could not be written"}),
            ));
            t.preview.before = None;
            t.preview.after = None;
        }
        if success {
            Ok(ReviewOutcome::Immediate("已执行"))
        } else {
            Ok(ReviewOutcome::Immediate("目标可能已变化；未应用请求"))
        }
    }

    fn review_async_shell(&mut self,id:&str,approve:bool) -> Result<ReviewOutcome,String> {
        let ticket=self.tickets.get(id).filter(|t|t.result.is_none()).ok_or("此请求已处理或过期")?;
        let owner=ticket.owner.clone();
        let shell=ticket.shell.clone().ok_or("待执行命令上下文已失效")?;
        let allowed=approve && self.shell_enabled && self.permission!=PermissionLevel::ReadOnly
            && !self.workspace_cancelled.load(std::sync::atomic::Ordering::Acquire)
            && self.workspace_root.as_deref().is_some_and(|root|
                super::command_exec::resolve_workspace_cwd(root,Some(&shell.cwd_display))
                    .is_ok_and(|(_,path)|path==shell.cwd_path));
        let result=if allowed {
            self.preset_tasks.launch_shell(&owner,id,shell,Arc::clone(&self.workspace_cancelled),Arc::clone(&self.shell_slots))?
        } else {
            self.preset_tasks.reject_shell(id)?;
            self.preset_tasks.shell_snapshot(&owner,id)?
        };
        let ticket=self.tickets.get_mut(id).ok_or("此请求已处理或过期")?;
        ticket.result=Some(result);
        ticket.preview.before=None;
        ticket.preview.after=None;
        ticket.shell=None;
        Ok(ReviewOutcome::Immediate(if allowed {"已提交后台任务"} else {"已拒绝"}))
    }

    pub(crate) fn review_all(&mut self, approve: bool) -> usize {
        self.expire();
        let ids: Vec<String> = self
            .tickets
            .iter()
            .filter(|(_, t)| t.result.is_none() && (!approve || t.preview.action != "shell"))
            .map(|(id, _)| id.clone())
            .collect();
        let mut count = 0;
        for id in ids {
            if matches!(self.review_ticket(&id, approve), Ok(ReviewOutcome::Immediate(_))) {
                count += 1;
            }
        }
        count
    }
}
