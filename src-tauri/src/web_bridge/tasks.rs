//! Asynchronous allowlisted presets. HTTP/MCP session loss is not process ownership.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    thread,
    time::Duration,
};
use base64::Engine as _;

use super::{
    gateway::{OutputObserver, PresetCommand, ShellCommand, ShellConcurrencyGate, powershell_command, preset_command, run_command_observed},
    oauth::{now_unix_ms, sha256_hex},
    task_archive::{DiskStream, Record, Store},
};

pub(super) struct TaskContext<'a> {
    pub(super) presets: &'a [PresetCommand],
    pub(super) root: Option<&'a Path>,
    pub(super) workspace_cancelled: &'a Arc<AtomicBool>,
    pub(super) slot: &'a Arc<Mutex<()>>,
}

const MAX_TASKS: usize = 32;
const STREAM_CAPACITY: usize = 512 * 1024;
// Per live gateway registry. Running/starting tasks reserve both stream limits;
// completed tasks retain full output until another task needs the memory.
const REGISTRY_OUTPUT_BUDGET: usize = 8 * 1024 * 1024;
const TASK_OUTPUT_RESERVATION: usize = 2 * STREAM_CAPACITY;
const COMPLETED_STREAM_TAIL: usize = 64 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 600;
pub(super) const MAX_TIMEOUT_SECS: u64 = 24 * 3600;
const MAX_READ_BYTES: usize = 32 * 1024;

pub(super) fn is_task_tool(name: &str) -> bool {
    matches!(name, "start_preset_task" | "list_preset_tasks" | "get_preset_task" |
        "read_preset_output" | "cancel_preset_task")
}

pub(super) fn add_tools(list: &mut Vec<Value>, presets: &[PresetCommand], has_tasks: bool, shell_enabled: bool) {
    if presets.is_empty() && !has_tasks && !shell_enabled { return; }
    if !presets.is_empty() {
        let names: Vec<&str> = presets.iter().map(|p| p.name.as_str()).collect();
        list.push(json!({
            "name":"start_preset_task",
            "description":"Start a locally allowlisted preset without waiting for completion. Use a unique request_key for each intended execution; retry with the same key to avoid duplicate runs. No arbitrary executable or arguments are accepted. Poll status and read output incrementally using task_id.",
            "inputSchema":{"type":"object","properties":{
                "name":{"type":"string","enum":names},
                "request_key":{"type":"string","minLength":1,"maxLength":128},
                "timeout_seconds":{"type":"integer","minimum":1,"maximum":MAX_TIMEOUT_SECS,"default":DEFAULT_TIMEOUT_SECS}
            },"required":["name","request_key"],"additionalProperties":false},
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false}
        }));
    }
    list.push(json!({
        "name":"list_preset_tasks",
        "description":"List owned recent tasks in this workspace. Reconnect with the same identity to recover task IDs; interrupted commands are never replayed.",
        "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
        "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false}
    }));
    list.push(json!({
        "name":"get_preset_task",
        "description":"Get owned task state, exit code and output offsets. Do not resubmit running tasks.",
        "inputSchema":{"type":"object","properties":{"task_id":{"type":"string"}},"required":["task_id"],"additionalProperties":false},
        "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false}
    }));
    list.push(json!({
        "name":"read_preset_output",
        "description":"Read owned stdout/stderr, including while running. Continue at next_offset (raw bytes); lost_bytes reports gaps. Base64 preserves exact bytes.",
        "inputSchema":{"type":"object","properties":{
            "task_id":{"type":"string"},"stream":{"type":"string","enum":["stdout","stderr"]},
            "offset":{"type":"integer","minimum":0,"default":0},
            "limit_bytes":{"type":"integer","minimum":1,"maximum":MAX_READ_BYTES,"default":16384},
            "encoding":{"type":"string","enum":["text","base64"],"default":"text"}
        },"required":["task_id","stream"],"additionalProperties":false},
        "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false}
    }));
    list.push(json!({
        "name":"cancel_preset_task",
        "description":"Request cancellation of owned task; poll until terminal.",
        "inputSchema":{"type":"object","properties":{"task_id":{"type":"string"}},"required":["task_id"],"additionalProperties":false},
        "annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false}
    }));
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum State { AwaitingApproval, Starting, Running, Succeeded, Failed, Cancelled, Rejected, TimedOut, Interrupted }
impl State {
    pub(super) fn terminal(self) -> bool { !matches!(self, Self::AwaitingApproval | Self::Starting | Self::Running) }
}

#[derive(Default)]
pub(super) struct Stream {
    bytes: VecDeque<u8>,
    pub(super) total: u64,
    pub(super) disk: Option<DiskStream>,
}
impl Stream {
    pub(super) fn from_disk(disk: DiskStream, total: u64) -> Self {
        Self { bytes: VecDeque::new(), total: total.max(disk.prefix), disk: Some(disk) }
    }
    fn append(&mut self, bytes: &[u8]) {
        if let Some(disk) = &mut self.disk { disk.append(bytes); }
        self.total = self.total.saturating_add(bytes.len() as u64);
        let bytes = if bytes.len() > STREAM_CAPACITY { &bytes[bytes.len()-STREAM_CAPACITY..] } else { bytes };
        let excess = (self.bytes.len() + bytes.len()).saturating_sub(STREAM_CAPACITY);
        self.bytes.drain(..excess);
        let needed = self.bytes.len() + bytes.len();
        if needed > self.bytes.capacity() {
            let target = needed.max(self.bytes.capacity().saturating_mul(2)).min(STREAM_CAPACITY);
            self.bytes.reserve_exact(target - self.bytes.len());
        }
        self.bytes.extend(bytes.iter().copied());
    }
    fn allocated(&self) -> usize { self.bytes.capacity() }
    fn trim_completed(&mut self) {
        let remove = self.bytes.len().saturating_sub(COMPLETED_STREAM_TAIL);
        self.bytes.drain(..remove);
        self.bytes.shrink_to_fit();
    }
    fn start(&self) -> u64 { self.total.saturating_sub(self.bytes.len() as u64) }
    fn page(&self, offset: u64, limit: usize, encoding: Encoding, terminal: bool) -> Result<Value, String> {
        if offset > self.total { return Err("Offset exceeds total bytes received".into()); }
        let memory_start = self.start();
        let archived = self.disk.as_ref().map_or(0, |d| d.prefix);
        let start = if archived > 0 { 0 } else { memory_start };
        let (actual, bytes) = if offset < memory_start && offset < archived {
            (offset, self.disk.as_ref().unwrap().page(offset, limit)?)
        } else {
            let actual = offset.max(memory_start);
            let bytes = self.bytes.iter().skip((actual-memory_start) as usize).take(limit).copied().collect();
            (actual, bytes)
        };
        let next = actual + bytes.len() as u64;
        let output = match encoding {
            Encoding::Text => String::from_utf8_lossy(&bytes).into_owned(),
            Encoding::Base64 => base64::engine::general_purpose::STANDARD.encode(&bytes),
        };
        Ok(json!({"offset":actual,"next_offset":next,"retained_from":start,"total_bytes":self.total,
            "lost_bytes":actual-offset,"returned_bytes":bytes.len(),"encoding":encoding,"output":output,
            "archived_bytes":archived,"memory_retained_from":memory_start,"archive_write_failed":self.disk.as_ref().is_some_and(|d|d.failed),
            "has_more":next<self.total,"terminal":terminal,"eof":terminal && next==self.total}))
    }
}

pub(super) struct Task {
    pub(super) id: String,
    pub(super) owner: String,
    pub(super) request_key: String,
    pub(super) preset: String,
    pub(super) shell_fingerprint: Option<String>,
    pub(super) timeout_seconds: u64,
    pub(super) created_at_ms: u64,
    pub(super) started_at_ms: Option<u64>,
    pub(super) finished_at_ms: Option<u64>,
    pub(super) state: State,
    pub(super) exit_code: Option<i32>,
    pub(super) error: Option<String>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) stdout: Stream,
    pub(super) stderr: Stream,
    pub(super) archive: Option<Record>,
    pub(super) archive_error: bool,
}
impl Task {
    fn snapshot(&self) -> Value {
        json!({"task_id":self.id,"preset":self.preset,"kind":if self.shell_fingerprint.is_some(){"powershell"}else{"preset"},"request_key":self.request_key,
            "state":self.state,"terminal":self.state.terminal(),"exit_code":self.exit_code,
            "error":self.error,"timeout_seconds":self.timeout_seconds,"created_at_ms":self.created_at_ms,
            "started_at_ms":self.started_at_ms,"finished_at_ms":self.finished_at_ms,
            "cancellation_requested":self.cancel.load(Ordering::Acquire),
            "archive_enabled":self.archive.is_some(),"archive_error":self.archive_error,
            "output_may_be_incomplete":self.state==State::Interrupted,
            "stdout":self.stream_snapshot(&self.stdout),
            "stderr":self.stream_snapshot(&self.stderr)})
    }
    fn stream_snapshot(&self, stream: &Stream) -> Value {
        let archived=stream.disk.as_ref().map_or(0, |d| d.prefix);
        json!({"total_bytes":stream.total,"retained_from":if archived>0 {0}else{stream.start()},
            "archived_bytes":archived,"memory_retained_from":stream.start(),
            "archive_write_failed":stream.disk.as_ref().is_some_and(|d|d.failed),
            "persisted_complete":stream.disk.is_some() && archived==stream.total &&
                !stream.disk.as_ref().is_some_and(|d|d.failed) && !self.archive_error && self.state!=State::Interrupted})
    }
    fn request_cancel(&mut self) {
        if self.state.terminal() {return;}
        self.cancel.store(true,Ordering::Release);
        if self.state==State::AwaitingApproval {self.settle(State::Cancelled,None,None);}
    }
    fn persist(&mut self) -> bool {
        if let Some(record) = &self.archive {
            if record.save(self).is_err() { self.archive_error=true; return false; }
        }
        true
    }
    pub(super) fn settle(&mut self, state: State, exit_code: Option<i32>, error: Option<String>) {
        self.state = state;
        self.exit_code = exit_code;
        self.error = error;
        self.finished_at_ms = Some(now_unix_ms());
        if let Some(disk)=&mut self.stdout.disk {disk.finish();}
        if let Some(disk)=&mut self.stderr.disk {disk.finish();}
        self.persist();
        if let Some(record)=&mut self.archive {record.release();}
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartArgs {
    name: String,
    request_key: String,
    timeout_seconds: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs { task_id: String }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {}
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all="snake_case")]
enum OutputStream { Stdout, Stderr }
#[derive(Clone, Copy, Deserialize, Serialize, Default)]
#[serde(rename_all="snake_case")]
enum Encoding { #[default] Text, Base64 }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    task_id: String,
    stream: OutputStream,
    #[serde(default)]
    offset: u64,
    limit_bytes: Option<usize>,
    #[serde(default)]
    encoding: Encoding,
}
fn parse<T: serde::de::DeserializeOwned>(args: &Value) -> Result<T,String> {
    serde_json::from_value(if args.is_null() {json!({})} else {args.clone()})
        .map_err(|_| "Invalid preset task arguments".into())
}

#[derive(Default)]
pub(super) struct PresetTasks {
    tasks: BTreeMap<String, Arc<Mutex<Task>>>,
    store: Option<Store>,
    archive_pending: bool,
    archive_error: Option<String>,
}
impl PresetTasks {
    pub(super) fn configure_archive(&mut self, store: Store) {
        self.store=Some(store);
        self.refresh_archive(false);
    }
    pub(super) fn change_workspace(&mut self, workspace: &Path) {
        if let Some(store)=&self.store {
            self.store=Some(store.for_workspace(workspace));
            self.refresh_archive(false);
        }
    }
    fn refresh_archive(&mut self, reserve: bool) {
        let Some(store)=&self.store else { return };
        match store.scan(reserve) {
            Ok(scan) => {
                self.archive_pending=scan.busy;
                self.archive_error=None;
                for id in scan.evicted {self.tasks.remove(&id);}
                for task in scan.tasks {
                    self.tasks.entry(task.id.clone()).or_insert_with(||Arc::new(Mutex::new(task)));
                }
            }
            Err(error) => { self.archive_error=Some(error); }
        }
    }
    pub(super) fn has_tasks(&self) -> bool { !self.tasks.is_empty() || self.archive_pending || self.archive_error.is_some() }
    pub(super) fn summaries(&self) -> Vec<Value> {
        let mut result: Vec<_> = self.tasks.values().filter_map(|t| t.lock().ok()).map(|t|
            json!({"task_id":t.id,"preset":t.preset,"kind":if t.shell_fingerprint.is_some(){"powershell"}else{"preset"},"state":t.state,"terminal":t.state.terminal(),
                "exit_code":t.exit_code,"created_at_ms":t.created_at_ms,
                "finished_at_ms":t.finished_at_ms,"cancellation_requested":t.cancel.load(Ordering::Acquire),
                "stdout_bytes":t.stdout.total,"stderr_bytes":t.stderr.total})).collect();
        result.sort_by_key(|t| std::cmp::Reverse(t["created_at_ms"].as_u64().unwrap_or(0)));
        result
    }
    pub(super) fn cancel_local(&self, id: &str) -> Result<(), String> {
        let mut task = self.tasks.get(id).ok_or("Task unavailable")?.lock().map_err(|_| "Task unavailable")?;
        task.request_cancel();
        Ok(())
    }
    // Registry membership is scoped to the active workspace generation.
    pub(super) fn cancel_owner(&self, owner: &str) {
        for record in self.tasks.values() {
            if let Ok(mut task) = record.lock() {
                if task.owner == sha256_hex(owner) {task.request_cancel();}
            }
        }
    }

    pub(super) fn cancel_active_workspace(&self) {
        for task in self.tasks.values() {
            if let Ok(mut task) = task.lock() {task.request_cancel();}
        }
    }
    pub(super) fn cancel_and_clear(&mut self) { self.cancel_active_workspace(); self.tasks.clear(); }
    fn owned(&self, owner: &str, id: &str) -> Result<std::sync::MutexGuard<'_,Task>,String> {
        let task = self.tasks.get(id).ok_or("Task unavailable")?.lock().map_err(|_| "Task unavailable")?;
        if task.owner != sha256_hex(owner) {return Err("Task unavailable".into());}
        Ok(task)
    }
    pub(super) fn call(&mut self, owner: &str, name: &str, args: &Value, context: TaskContext<'_>) -> Result<Value,String> {
        let TaskContext { presets, root, workspace_cancelled, slot } = context;
        if self.archive_pending {self.refresh_archive(false);}
        match name {
            "start_preset_task" => {
                let args: StartArgs = parse(args)?;
                self.start(owner,args,presets,root,workspace_cancelled,slot)
            },
            "list_preset_tasks" => {
                let _: ListArgs = parse(args)?;
                let mut result: Vec<_> = self.tasks.values().filter_map(|t| t.lock().ok())
                    .filter(|t| t.owner==sha256_hex(owner)).map(|t| t.snapshot()).collect();
                result.sort_by_key(|t| std::cmp::Reverse(t["created_at_ms"].as_u64().unwrap_or(0)));
                Ok(json!({"tasks":result,"archive_pending":self.archive_pending,"archive_error":self.archive_error}))
            },
            "get_preset_task" => {
                let args: IdArgs = parse(args)?;
                Ok(self.owned(owner,&args.task_id)?.snapshot())
            },
            "cancel_preset_task" => {
                let args: IdArgs = parse(args)?;
                let mut task=self.owned(owner,&args.task_id)?;
                task.request_cancel();
                Ok(task.snapshot())
            },
            "read_preset_output" => {
                let args: ReadArgs = parse(args)?;
                let limit=args.limit_bytes.unwrap_or(16*1024);
                if limit==0 || limit>MAX_READ_BYTES { return Err("Output page limit is invalid".into()); }
                let task=self.owned(owner,&args.task_id)?;
                let stream=match args.stream {OutputStream::Stdout=>&task.stdout,OutputStream::Stderr=>&task.stderr};
                stream.page(args.offset,limit,args.encoding,task.state.terminal())
            },
            _=>Err("Unknown preset task tool".into()),
        }
    }

    pub(super) fn cancel_shell_tasks(&self) {
        for record in self.tasks.values() {
            if let Ok(mut task)=record.lock() {
                if task.shell_fingerprint.is_some() {task.request_cancel();}
            }
        }
    }

    pub(super) fn cancel_running_shell_tasks(&self) {
        for record in self.tasks.values() {
            if let Ok(mut task)=record.lock()
                && task.shell_fingerprint.is_some() && matches!(task.state,State::Starting|State::Running) {
                task.request_cancel();
            }
        }
    }

    pub(super) fn cancel_preset_tasks(&self) {
        for record in self.tasks.values() {
            if let Ok(mut task)=record.lock() && task.shell_fingerprint.is_none() {task.request_cancel();}
        }
    }

    pub(super) fn awaiting_approval(&self,id:&str) -> bool {
        self.tasks.get(id).and_then(|r|r.lock().ok()).is_some_and(|t|t.state==State::AwaitingApproval)
    }

    pub(super) fn shell_snapshot(&self,owner:&str,id:&str) -> Result<Value,String> {
        let task=self.owned(owner,id)?;
        let mut value=task.snapshot();
        if task.state==State::AwaitingApproval {
            value["request_id"]=json!(id);
            value["instruction"]=json!("Approve in WeBridge, then query get_preset_task or check_file_request.");
        }
        Ok(value)
    }

    pub(super) fn reject_shell(&self,id:&str) -> Result<(),String> {
        let mut task=self.tasks.get(id).ok_or("Task unavailable")?.lock().map_err(|_|"Task unavailable")?;
        if task.state!=State::AwaitingApproval {return Err("Task is no longer awaiting approval".into());}
        task.settle(State::Rejected,None,None);
        Ok(())
    }

    pub(super) fn shell_retry(&mut self,owner:&str,key:&str,fingerprint:&str) -> Result<Option<Value>,String> {
        if self.archive_pending {self.refresh_archive(false);}
        let owner_hash=sha256_hex(owner);
        for record in self.tasks.values() {
            let t=record.lock().map_err(|_|"Task unavailable")?;
            if t.owner==owner_hash && t.request_key==key {
                if t.shell_fingerprint.as_deref()!=Some(fingerprint) {return Err("request_key was already used for a different task".into());}
                let id=t.id.clone();
                drop(t);
                return self.shell_snapshot(owner,&id).map(Some);
            }
        }
        Ok(None)
    }

    pub(super) fn reserve_shell(&mut self,owner:&str,key:&str,fingerprint:&str,timeout:u64,
        awaiting:bool,workspace_cancelled:&Arc<AtomicBool>) -> Result<(Value,bool),String> {
        if let Some(value)=self.shell_retry(owner,key,fingerprint)? {return Ok((value,false));}
        if workspace_cancelled.load(Ordering::Acquire) {return Err("Workspace is no longer active".into());}
        if self.tasks.values().any(|t|t.lock().map_or(true,|t|!t.state.terminal())) {
            return Err("Another asynchronous task is active in this channel".into());
        }
        if self.store.is_some() {
            self.refresh_archive(false);
            if let Some(value)=self.shell_retry(owner,key,fingerprint)? {return Ok((value,false));}
            if self.archive_pending {return Err("Previous runtime task is still settling; retry later".into());}
            if let Some(error)=&self.archive_error {return Err(error.clone());}
            self.refresh_archive(true);
            if self.archive_pending {return Err("Previous runtime task is still settling; retry later".into());}
            if let Some(error)=&self.archive_error {return Err(error.clone());}
        }
        if self.tasks.len()>=MAX_TASKS {
            let oldest=self.tasks.iter().filter_map(|(id,t)|{
                let t=t.lock().ok()?;
                t.state.terminal().then_some((id.clone(),t.created_at_ms))
            }).min_by_key(|(_,ms)|*ms).map(|(id,_)|id);
            self.tasks.remove(&oldest.ok_or("Task capacity reached")?);
        }
        self.reserve_output_for_new_task()?;
        let id=crate::security::random_prefixed_id("gb-task-");
        let mut task=Task{
            id:id.clone(),owner:sha256_hex(owner),request_key:key.into(),preset:"PowerShell".into(),
            shell_fingerprint:Some(fingerprint.into()),timeout_seconds:timeout,created_at_ms:now_unix_ms(),
            started_at_ms:None,finished_at_ms:None,state:if awaiting {State::AwaitingApproval}else{State::Starting},
            exit_code:None,error:None,cancel:Arc::new(AtomicBool::new(false)),
            stdout:Stream::default(),stderr:Stream::default(),archive:None,archive_error:false,
        };
        if let Some(store)=&self.store {store.create(&mut task)?;}
        self.tasks.insert(id.clone(),Arc::new(Mutex::new(task)));
        self.shell_snapshot(owner,&id).map(|value|(value,true))
    }

    pub(super) fn launch_shell(&self,owner:&str,id:&str,shell:ShellCommand,
        workspace_cancelled:Arc<AtomicBool>,slots:Arc<ShellConcurrencyGate>) -> Result<Value,String> {
        let record=self.tasks.get(id).ok_or("Task unavailable")?;
        {
            let mut task=self.owned(owner,id)?;
            if !matches!(task.state,State::Starting|State::AwaitingApproval) || task.shell_fingerprint.is_none() {
                return Err("Task cannot be started again".into());
            }
            if task.cancel.load(Ordering::Acquire)||workspace_cancelled.load(Ordering::Acquire) {
                task.settle(State::Cancelled,None,None);return Ok(task.snapshot());
            }
            task.state=State::Starting;
            if !task.persist() {
                task.settle(State::Failed,None,Some("Cannot persist approved task".into()));return Ok(task.snapshot());
            }
        }
        let worker=Arc::clone(record);
        if thread::Builder::new().name("gwb-shell-task".into()).spawn(move||
            execute_shell(worker,shell,workspace_cancelled,slots)).is_err() {
            if let Ok(mut task)=record.lock(){task.settle(State::Failed,None,Some("Cannot start worker".into()));}
        }
        self.shell_snapshot(owner,id)
    }

    fn reserve_output_for_new_task(&self) -> Result<(), String> {
        let mut accounted = TASK_OUTPUT_RESERVATION;
        let mut completed = Vec::new();
        for (id, record) in &self.tasks {
            let task = record.lock().map_err(|_| "Task unavailable")?;
            if task.state.terminal() {
                accounted += task.stdout.allocated() + task.stderr.allocated();
                completed.push((task.finished_at_ms.unwrap_or(task.created_at_ms), id));
            } else {
                accounted += TASK_OUTPUT_RESERVATION;
            }
        }
        if accounted <= REGISTRY_OUTPUT_BUDGET { return Ok(()); }
        completed.sort_unstable();
        for (_, id) in completed {
            let mut task = self.tasks[id].lock().map_err(|_| "Task unavailable")?;
            let before = task.stdout.allocated() + task.stderr.allocated();
            task.stdout.trim_completed();
            task.stderr.trim_completed();
            let after = task.stdout.allocated() + task.stderr.allocated();
            accounted = accounted.saturating_sub(before.saturating_sub(after));
            if accounted <= REGISTRY_OUTPUT_BUDGET { return Ok(()); }
        }
        Err("Preset output budget reached; wait for running tasks to finish".into())
    }

    fn start(&mut self, owner:&str,args:StartArgs,presets:&[PresetCommand],root:Option<&Path>,
        workspace_cancelled:&Arc<AtomicBool>,slot:&Arc<Mutex<()>>) -> Result<Value,String> {
        let key=args.request_key.trim();
        if key.is_empty() || key.len()>128 || key.chars().any(char::is_control) {return Err("Invalid request_key".into());}
        let timeout=args.timeout_seconds.unwrap_or(DEFAULT_TIMEOUT_SECS);
        if !(1..=MAX_TIMEOUT_SECS).contains(&timeout) {return Err("Timeout outside allowed range".into());}
        // A retry must resolve the original task, even after preset definitions change.
        for record in self.tasks.values() {
            let t=record.lock().map_err(|_| "Task unavailable")?;
            if t.owner==sha256_hex(owner) && t.request_key==key {
                if t.shell_fingerprint.is_some() || !t.preset.eq_ignore_ascii_case(args.name.trim()) || t.timeout_seconds!=timeout {
                    return Err("request_key was already used for a different task".into());
                }
                return Ok(t.snapshot());
            }
        }
        // Do not replay or create a duplicate while a previous runtime is
        // cancelling. Check before pruning to preserve live leases.
        if self.store.is_some() {
            if self.tasks.values().any(|t|t.lock().map_or(true,|t|!t.state.terminal())) {
                return Err("Another preset task is running".into());
            }
            self.refresh_archive(true);
            if self.archive_pending { return Err("Previous runtime task is still settling; retry later".into()); }
            if let Some(error)=&self.archive_error {return Err(error.clone());}
            // A record may have appeared while the previous gateway settled.
            for record in self.tasks.values() {
                let t=record.lock().map_err(|_| "Task unavailable")?;
                if t.owner==sha256_hex(owner) && t.request_key==key {
                    if !t.preset.eq_ignore_ascii_case(args.name.trim()) || t.timeout_seconds!=timeout {
                        return Err("request_key was already used for a different task".into());
                    }
                    return Ok(t.snapshot());
                }
            }
        }
        let preset=presets.iter().find(|p| p.name.eq_ignore_ascii_case(args.name.trim()))
            .ok_or("Preset not found in allowlist")?.clone();
        let root=root.ok_or("Workspace root is unavailable")?.to_path_buf();
        if workspace_cancelled.load(Ordering::Acquire) {return Err("Workspace is no longer active".into());}
        if self.tasks.len()>=MAX_TASKS {
            let oldest=self.tasks.iter().filter_map(|(id,t)| {
                let t=t.lock().ok()?;
                t.state.terminal().then_some((id.clone(),t.created_at_ms))
            }).min_by_key(|(_,ms)| *ms).map(|(id,_)| id);
            self.tasks.remove(&oldest.ok_or("Task capacity reached")?);
        }
        self.reserve_output_for_new_task()?;
        let id=crate::security::random_prefixed_id("gb-task-");
        let mut task=Task{
            id:id.clone(),owner:sha256_hex(owner),request_key:key.into(),preset:preset.name.clone(),shell_fingerprint:None,
            timeout_seconds:timeout,created_at_ms:now_unix_ms(),started_at_ms:None,finished_at_ms:None,
            state:State::Starting,exit_code:None,error:None,cancel:Arc::new(AtomicBool::new(false)),
            stdout:Stream::default(),stderr:Stream::default(),archive:None,archive_error:false,
        };
        if let Some(store)=&self.store {store.create(&mut task)?;}
        let record=Arc::new(Mutex::new(task));
        self.tasks.insert(id,Arc::clone(&record));
        let worker=Arc::clone(&record);
        let workspace_cancelled=Arc::clone(workspace_cancelled);
        let slot=Arc::clone(slot);
        if thread::Builder::new().name("gwb-preset-task".into()).spawn(move ||
            execute(worker,preset,root,timeout,workspace_cancelled,slot)).is_err() {
            if let Ok(mut task)=record.lock() {task.settle(State::Failed,None,Some("Cannot start worker".into()));}
        }
        let snapshot=record.lock().map_err(|_| "Task unavailable")?.snapshot();
        Ok(snapshot)
    }
}

fn execute(record:Arc<Mutex<Task>>,preset:PresetCommand,root:PathBuf,timeout:u64,
    workspace_cancelled:Arc<AtomicBool>,slot:Arc<Mutex<()>>) {
    let Ok(_guard)=slot.try_lock() else {
        if let Ok(mut task)=record.lock(){task.settle(State::Failed,None,Some("Another preset command is running".into()));}
        return;
    };
    execute_command(record,preset_command(&preset),root,timeout,workspace_cancelled);
}

fn execute_shell(record:Arc<Mutex<Task>>,shell:ShellCommand,workspace_cancelled:Arc<AtomicBool>,slots:Arc<ShellConcurrencyGate>) {
    let Some(_guard)=slots.try_acquire() else {
        if let Ok(mut task)=record.lock(){task.settle(State::Failed,None,Some("Too many concurrent PowerShell commands (max 2)".into()));}
        return;
    };
    let command=powershell_command(&shell);
    execute_command(record,command,shell.cwd_path,shell.timeout.as_secs(),workspace_cancelled);
}

fn execute_command(record:Arc<Mutex<Task>>,command:std::process::Command,root:PathBuf,timeout:u64,
    workspace_cancelled:Arc<AtomicBool>) {
    let cancel=match record.lock() {
        Ok(mut task)=>{
            if task.cancel.load(Ordering::Acquire)||workspace_cancelled.load(Ordering::Acquire) {
                task.settle(State::Cancelled,None,None);return;
            }
            task.state=State::Running;task.started_at_ms=Some(now_unix_ms());
            if !task.persist() {task.settle(State::Failed,None,Some("Cannot persist task start".into()));return;}
            Arc::clone(&task.cancel)
        },
        Err(_)=>return,
    };
    let reader=Arc::clone(&record);
    let observer:OutputObserver=Arc::new(move |stderr,bytes| {
        if let Ok(mut task)=reader.lock() {
            if stderr {task.stderr.append(bytes);} else {task.stdout.append(bytes);}
        }
    });
    let cancelled=|| cancel.load(Ordering::Acquire)||workspace_cancelled.load(Ordering::Acquire);
    let result=run_command_observed(command,&root,Duration::from_secs(timeout),1,1,&cancelled,Some(observer));
    if let Ok(mut task)=record.lock() {
        match result {
            Ok(output) => {
                let state=if output.cancelled {State::Cancelled} else if output.timed_out {State::TimedOut}
                    else if output.success(){State::Succeeded}else{State::Failed};
                task.settle(state,output.exit_code,None);
            },
            Err(error) => task.settle(if cancelled(){State::Cancelled}else{State::Failed},None,Some(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_output_reports_eviction_and_cursor() {
        let mut stream=Stream::default();
        stream.append(&vec![b'a';STREAM_CAPACITY]);
        stream.append(b"tail");
        assert_eq!(stream.start(),4);
        let page=stream.page(0,8,Encoding::Text,false).unwrap();
        assert_eq!(page["lost_bytes"],4);
        assert_eq!(page["next_offset"],12);
        let tail=stream.page(stream.total-4,4,Encoding::Text,true).unwrap();
        assert_eq!(tail["output"],"tail");
        assert_eq!(tail["eof"],true);
    }

    #[test]
    fn output_budget_preserves_active_output_and_evicts_oldest_completed_tails() {
        let mut tasks = PresetTasks::default();
        for index in 0..8 {
            let mut task = Task {
                id: format!("task-{index}"), owner: "test".into(), request_key: format!("key-{index}"),
                preset: "test".into(), shell_fingerprint:None, timeout_seconds: 600, created_at_ms: index,
                started_at_ms: Some(index), finished_at_ms: Some(index),
                state: State::Succeeded, exit_code: Some(0), error: None,
                cancel: Arc::new(AtomicBool::new(false)), stdout: Stream::default(), stderr: Stream::default(),
                archive: None, archive_error: false,
            };
            task.stdout.append(&vec![b'a'; STREAM_CAPACITY - 4]);
            task.stdout.append(b"tail");
            task.stderr.append(&vec![b'b'; STREAM_CAPACITY]);
            assert!(task.stdout.allocated() <= STREAM_CAPACITY);
            tasks.tasks.insert(task.id.clone(), Arc::new(Mutex::new(task)));
        }
        tasks.reserve_output_for_new_task().unwrap();
        let used: usize = tasks.tasks.values().map(|t| {
            let task = t.lock().unwrap();
            task.stdout.allocated() + task.stderr.allocated()
        }).sum();
        assert!(used + TASK_OUTPUT_RESERVATION <= REGISTRY_OUTPUT_BUDGET);
        let first = tasks.tasks["task-0"].lock().unwrap();
        assert_eq!(first.stdout.total, STREAM_CAPACITY as u64);
        assert_eq!(first.stdout.start(), (STREAM_CAPACITY - COMPLETED_STREAM_TAIL) as u64);
        let page = first.stdout.page(0, 4, Encoding::Text, true).unwrap();
        assert_eq!(page["lost_bytes"], (STREAM_CAPACITY - COMPLETED_STREAM_TAIL) as u64);
        let tail = first.stdout.page(first.stdout.total - 4, 4, Encoding::Text, true).unwrap();
        assert_eq!(tail["output"], "tail");
        assert_eq!(tail["eof"], true);
        assert_eq!(tasks.tasks["task-7"].lock().unwrap().stdout.start(), 0);
        drop(first);
        // In-flight tasks reserve both full streams even when no bytes are present.
        for task in tasks.tasks.values() {
            task.lock().unwrap().state = State::Running;
        }
        assert!(tasks.reserve_output_for_new_task().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn tasks_stream_reconnect_deduplicate_isolate_and_cancel() {
        let mut tasks=PresetTasks::default();
        let preset=PresetCommand{name:"stream".into(),command:"powershell.exe".into(),
            args:vec!["-NoProfile".into(),"-NonInteractive".into(),"-Command".into(),
                "[Console]::WriteLine('first'); Start-Sleep -Seconds 3; [Console]::WriteLine('last')".into()],
            description:String::new()};
        let root=std::env::current_dir().unwrap();
        let workspace=Arc::new(AtomicBool::new(false));
        let slot=Arc::new(Mutex::new(()));
        let presets=[preset];
        let mut call=|owner:&str,name:&str,args:Value| tasks.call(owner,name,&args,TaskContext { presets: &presets, root: Some(&root), workspace_cancelled: &workspace, slot: &slot });
        let start=json!({"name":"stream","request_key":"unique","timeout_seconds":10});
        let first=call("client-a","start_preset_task",start.clone()).unwrap();
        let id=first["task_id"].as_str().unwrap().to_owned();
        let second=call("client-a","start_preset_task",start).unwrap();
        assert_eq!(second["task_id"],id);
        assert!(call("client-b","get_preset_task",json!({"task_id":id})).is_err());
        let deadline=std::time::Instant::now()+Duration::from_secs(5);
        loop {
            let page=call("client-a","read_preset_output",json!({"task_id":id,"stream":"stdout"})).unwrap();
            if page["output"].as_str().unwrap().contains("first") {
                assert_eq!(page["terminal"],false);
                break;
            }
            assert!(std::time::Instant::now()<deadline,"no live output: {page}");
            thread::sleep(Duration::from_millis(30));
        }
        let listed=call("client-a","list_preset_tasks",json!({})).unwrap();
        assert_eq!(listed["tasks"].as_array().unwrap().len(),1);
        call("client-a","cancel_preset_task",json!({"task_id":id})).unwrap();
        let deadline=std::time::Instant::now()+Duration::from_secs(5);
        loop {
            let state=call("client-a","get_preset_task",json!({"task_id":id})).unwrap();
            if state["terminal"]==true {assert_eq!(state["state"],"cancelled");break;}
            assert!(std::time::Instant::now()<deadline,"task did not cancel");
            thread::sleep(Duration::from_millis(30));
        }
    }

    #[cfg(windows)]
    #[test]
    fn e3_durable_task_output_restart_and_scope_isolation() {
        use std::time::Instant;
        use std::fs;
        struct Temp(PathBuf);
        impl Drop for Temp {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
        let temp=Temp(std::env::temp_dir().join(crate::security::random_prefixed_id("e3-task-test-")));
        let root=temp.0.join("workspace");
        let other=temp.0.join("other");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&other).unwrap();
        let store=Store::new(temp.0.join("journal"),"test-auth-scope".into(),&root);
        let mut tasks=PresetTasks::default();
        tasks.configure_archive(store.clone());
        let python=Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("runtime/python/python.exe");
        let presets=[PresetCommand{name:"large-output".into(),command:python.to_string_lossy().into_owned(),
            args:vec!["-B".into(),"-c".into(),
            "import sys,time; sys.stdout.buffer.write(b'A'*1310720); sys.stdout.flush(); sys.stderr.buffer.write(b'B'*786432); sys.stderr.flush(); time.sleep(1); sys.stdout.buffer.write(b'END'); sys.stdout.flush()".into()],
            description:String::new()}];
        let workspace=Arc::new(AtomicBool::new(false));
        let slot=Arc::new(Mutex::new(()));
        let context=||TaskContext{presets:&presets,root:Some(&root),workspace_cancelled:&workspace,slot:&slot};
        let args=json!({"name":"large-output","request_key":"once","timeout_seconds":7200});
        let start=tasks.call("client-a","start_preset_task",&args,context()).unwrap();
        let id=start["task_id"].as_str().unwrap().to_owned();
        let deadline=Instant::now()+Duration::from_secs(15);
        loop {
            let state=tasks.call("client-a","get_preset_task",&json!({"task_id":id}),context()).unwrap();
            if state["stdout"]["total_bytes"].as_u64().unwrap()>=1310720 {
                let page=tasks.call("client-a","read_preset_output",&json!({"task_id":id,"stream":"stdout","offset":0,"limit_bytes":32}),context()).unwrap();
                assert_eq!(page["output"],"A".repeat(32));
                assert_eq!(page["lost_bytes"],0);
                assert!(page["memory_retained_from"].as_u64().unwrap()>0);
                break;
            }
            assert!(Instant::now()<deadline,"live output did not arrive: {state}");
            thread::sleep(Duration::from_millis(20));
        }
        loop {
            let state=tasks.call("client-a","get_preset_task",&json!({"task_id":id}),context()).unwrap();
            if state["terminal"]==true {
                assert_eq!(state["state"],"succeeded","{state}");
                assert_eq!(state["stdout"]["total_bytes"],1310723);
                assert_eq!(state["stderr"]["total_bytes"],786432);
                assert_eq!(state["stdout"]["persisted_complete"],true);
                assert_eq!(state["stderr"]["persisted_complete"],true);
                break;
            }
            assert!(Instant::now()<deadline,"task did not finish");
            thread::sleep(Duration::from_millis(20));
        }
        drop(tasks);
        let mut recovered=PresetTasks::default();
        recovered.configure_archive(store.clone());
        let retry=recovered.call("client-a","start_preset_task",&args,context()).unwrap();
        assert_eq!(retry["task_id"],id);
        assert_eq!(retry["state"],"succeeded");
        for (stream,len,byte) in [("stdout",1310723,b'A'),("stderr",786432,b'B')] {
            let mut offset=0;
            let mut bytes=Vec::new();
            loop {
                let page=recovered.call("client-a","read_preset_output",&json!({"task_id":id,"stream":stream,"offset":offset,"limit_bytes":32768,"encoding":"base64"}),context()).unwrap();
                assert_eq!(page["lost_bytes"],0);
                let decoded=base64::engine::general_purpose::STANDARD.decode(page["output"].as_str().unwrap()).unwrap();
                bytes.extend(decoded);
                offset=page["next_offset"].as_u64().unwrap();
                if page["eof"]==true {break;}
                assert!(offset<=len);
            }
            let mut expected=vec![byte; if stream=="stdout"{len as usize-3}else{len as usize}];
            if stream=="stdout"{expected.extend(b"END");}
            assert_eq!(bytes,expected);
        }
        assert!(recovered.call("client-b","get_preset_task",&json!({"task_id":id}),context()).is_err());
        let mut different=PresetTasks::default();
        different.configure_archive(store.for_workspace(&other));
        assert_eq!(different.call("client-a","list_preset_tasks",&json!({}),context()).unwrap()["tasks"],json!([]));
        let mut rotated=PresetTasks::default();
        rotated.configure_archive(Store::new(temp.0.join("journal"),"rotated-auth".into(),&root));
        assert_eq!(rotated.call("client-a","list_preset_tasks",&json!({}),context()).unwrap()["tasks"],json!([]));
    }

    #[cfg(windows)]
    #[test]
    fn e3_archive_lease_interruption_output_quota_and_retention() {
        use super::super::task_archive::DISK_STREAM_LIMIT;
        use std::fs;
        struct Temp(PathBuf);
        impl Drop for Temp {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
        let temp=Temp(std::env::temp_dir().join(crate::security::random_prefixed_id("e3-quota-test-")));
        let store=Store::new(temp.0.clone(),"scope".into(),Path::new("workspace"));
        let make=|key:&str|Task {
            id:crate::security::random_prefixed_id("gb-task-"),owner:sha256_hex("client-a"),request_key:key.into(),preset:"fixture".into(),shell_fingerprint:None,
            timeout_seconds:600,created_at_ms:now_unix_ms(),started_at_ms:None,finished_at_ms:None,state:State::Starting,
            exit_code:None,error:None,cancel:Arc::new(AtomicBool::new(false)),stdout:Stream::default(),stderr:Stream::default(),
            archive:None,archive_error:false,
        };
        let mut task=make("interrupted");
        let id=task.id.clone();
        store.create(&mut task).unwrap();
        task.state=State::Running;
        assert!(task.persist());
        task.stdout.append(b"committed prefix");
        let busy=store.scan(false).unwrap();
        assert!(busy.busy && busy.tasks.is_empty());
        // Simulate loss of worker/metadata completion, not an actual OS crash.
        drop(task);
        let restored=store.scan(false).unwrap();
        assert!(!restored.busy);
        let task=&restored.tasks[0];
        assert_eq!(task.id,id);
        assert_eq!(task.state,State::Interrupted);
        assert_eq!(task.snapshot()["output_may_be_incomplete"],true);
        assert_eq!(task.stdout.page(0,32,Encoding::Text,true).unwrap()["output"],"committed prefix");
        drop(restored);
        let mut task=make("quota");
        let id=task.id.clone();
        store.create(&mut task).unwrap();
        for _ in 0..(DISK_STREAM_LIMIT as usize/4096) {task.stdout.append(&[b'a';4096]);}
        task.stdout.append(&vec![b'b';STREAM_CAPACITY+100]);
        task.settle(State::Succeeded,Some(0),None);
        assert_eq!(task.stdout.disk.as_ref().unwrap().prefix,DISK_STREAM_LIMIT);
        let gap=task.stdout.page(DISK_STREAM_LIMIT,4,Encoding::Text,true).unwrap();
        assert_eq!(gap["lost_bytes"],100);
        assert_eq!(gap["output"],"bbbb");
        drop(task);
        let restored=store.scan(false).unwrap();
        let task=restored.tasks.iter().find(|task|task.id==id).unwrap();
        let gap=task.stdout.page(DISK_STREAM_LIMIT,4,Encoding::Text,true).unwrap();
        assert_eq!(gap["lost_bytes"],STREAM_CAPACITY+100);
        assert_eq!(gap["eof"],true);
        assert_eq!(task.snapshot()["stdout"]["persisted_complete"],false);
        drop(restored);
        // Reserve 32 archive slots across all scopes; oldest terminal records
        // are evicted before another execution, never while a lease is held.
        for i in 0..32 {
            let scan=store.scan(true).unwrap();
            assert!(!scan.busy);
            let mut task=make(&format!("quota-{i}"));
            store.create(&mut task).unwrap();
            task.settle(State::Succeeded,Some(0),None);
        }
        assert_eq!(store.scan(false).unwrap().tasks.len(),32);
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(),32);
        // Lazy expiration on activation/new execution removes terminal data.
        let mut aged=store.scan(false).unwrap().tasks.remove(0);
        let aged_id=aged.id.clone();
        aged.finished_at_ms=Some(now_unix_ms().saturating_sub(8*24*3600*1000));
        assert!(aged.persist());
        drop(aged);
        let expired=store.scan(false).unwrap();
        assert!(expired.evicted.contains(&aged_id));
        assert_eq!(expired.tasks.len(),31);
        assert!(!temp.0.join(aged_id).exists());
    }

}
