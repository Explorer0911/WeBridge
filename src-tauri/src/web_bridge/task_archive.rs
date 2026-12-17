//! Bounded, local task journal. No executable/command is replayed from disk.
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use super::{oauth::{now_unix_ms, sha256_hex}, tasks::{State, Task, Stream}};

pub(super) const DISK_STREAM_LIMIT: u64 = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 32;
const RETENTION_MS: u64 = 7 * 24 * 3600 * 1000;
const META_LIMIT: u64 = 16 * 1024;
const FILES: [&str; 5] = ["task.json", "task.json.tmp", "stdout.bin", "stderr.bin", "lease"];

fn regular(path: &Path, directory: bool) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else { return false };
    #[cfg(windows)]
    if meta.file_attributes() & 0x400 != 0 { return false; }
    !meta.file_type().is_symlink() && if directory { meta.is_dir() } else { meta.is_file() }
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("gb-task-").is_some_and(|s| s.len() == 48 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn digest(s: &str) -> bool { s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) }

#[derive(Serialize, Deserialize)]
struct Metadata {
    version: u32,
    scope: String,
    id: String,
    owner: String,
    request_key: String,
    preset: String,
    #[serde(default)]
    shell_fingerprint: Option<String>,
    timeout_seconds: u64,
    created_at_ms: u64,
    started_at_ms: Option<u64>,
    finished_at_ms: Option<u64>,
    state: State,
    exit_code: Option<i32>,
    error: Option<String>,
    stdout_total: u64,
    stderr_total: u64,
    stdout_failed: bool,
    stderr_failed: bool,
}

pub(super) struct DiskStream {
    path: PathBuf,
    writer: Option<File>,
    pub(super) prefix: u64,
    pub(super) failed: bool,
}
impl DiskStream {
    fn create(path: PathBuf) -> std::io::Result<Self> {
        let writer = OpenOptions::new().write(true).create_new(true).open(&path)?;
        Ok(Self { path, writer: Some(writer), prefix: 0, failed: false })
    }
    fn reopen(path: PathBuf, failed: bool) -> Result<Self, String> {
        if !regular(&path, false) { return Err("Task archive output file invalid".into()); }
        let prefix = fs::metadata(&path).map_err(|_| "Task archive output unavailable")?.len();
        if prefix > DISK_STREAM_LIMIT { return Err("Task archive output exceeds limit".into()); }
        Ok(Self { path, writer: None, prefix, failed })
    }
    pub(super) fn append(&mut self, bytes: &[u8]) {
        if self.failed || self.prefix >= DISK_STREAM_LIMIT { return; }
        let Some(writer) = &mut self.writer else { return };
        let take = bytes.len().min((DISK_STREAM_LIMIT - self.prefix) as usize);
        if writer.write_all(&bytes[..take]).is_ok() { self.prefix += take as u64; }
        else {
            // A partial write is still a valid prefix, but never append after an IO error.
            self.failed = true;
            if let Ok(meta) = writer.metadata() { self.prefix = meta.len().min(DISK_STREAM_LIMIT); }
        }
    }
    pub(super) fn finish(&mut self) {
        if let Some(writer) = self.writer.take() {
            if writer.sync_all().is_err() { self.failed = true; }
        }
    }
    pub(super) fn page(&self, offset: u64, limit: usize) -> Result<Vec<u8>, String> {
        if !regular(&self.path, false) { return Err("Archived output unavailable".into()); }
        let mut file = File::open(&self.path).map_err(|_| "Archived output unavailable")?;
        file.seek(SeekFrom::Start(offset)).map_err(|_| "Archived output seek failed")?;
        let mut bytes = vec![0; limit.min((self.prefix - offset) as usize)];
        file.read_exact(&mut bytes).map_err(|_| "Archived output read failed")?;
        Ok(bytes)
    }
}

pub(super) struct Record {
    dir: PathBuf,
    scope: String,
    lease: Option<File>,
}
impl Record {
    pub(super) fn save(&self, task: &Task) -> Result<(), String> {
        let meta = Metadata {
            version: 1, scope: self.scope.clone(), id: task.id.clone(), owner: task.owner.clone(),
            request_key: task.request_key.clone(), preset: task.preset.clone(), shell_fingerprint: task.shell_fingerprint.clone(), timeout_seconds: task.timeout_seconds,
            created_at_ms: task.created_at_ms, started_at_ms: task.started_at_ms, finished_at_ms: task.finished_at_ms,
            state: task.state, exit_code: task.exit_code, error: task.error.as_ref().map(|s| s.chars().take(1024).collect()),
            stdout_total: task.stdout.total, stderr_total: task.stderr.total,
            stdout_failed: task.stdout.disk.as_ref().is_some_and(|s| s.failed),
            stderr_failed: task.stderr.disk.as_ref().is_some_and(|s| s.failed),
        };
        let bytes = serde_json::to_vec(&meta).map_err(|_| "Task archive serialization failed")?;
        let tmp = self.dir.join("task.json.tmp");
        let target = self.dir.join("task.json");
        if tmp.exists() && !regular(&tmp, false) { return Err("Invalid archive metadata temporary file".into()); }
        let mut file = File::create(&tmp).map_err(|_| "Task archive metadata write failed")?;
        file.write_all(&bytes).and_then(|_| file.sync_all()).map_err(|_| "Task archive metadata write failed")?;
        drop(file);
        fs::rename(&tmp, &target).map_err(|_| "Task archive metadata replace failed".into())
    }
    pub(super) fn release(&mut self) { self.lease.take(); }
}

fn acquire(path: &Path, create: bool) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    if create { options.create_new(true); }
    // Exclusive until the worker has settled and output handles are closed.
    // On Windows a crashed process releases the handle automatically.
    #[cfg(windows)]
    options.share_mode(0);
    options.open(path)
}

#[derive(Clone)]
pub(super) struct Store {
    root: PathBuf,
    identity: String,
    scope: String,
}
pub(super) struct Scan {
    pub(super) tasks: Vec<Task>,
    pub(super) busy: bool,
    pub(super) evicted: Vec<String>,
}

impl Store {
    pub(super) fn new(root: PathBuf, identity: String, workspace: &Path) -> Self {
        let scope = sha256_hex(&format!("task-archive-v1\n{identity}\n{}", workspace.to_string_lossy()));
        Self { root, identity, scope }
    }
    pub(super) fn for_workspace(&self, workspace: &Path) -> Self {
        Self::new(self.root.clone(), self.identity.clone(), workspace)
    }
    fn prepare(&self) -> Result<(), String> {
        fs::create_dir_all(&self.root).map_err(|_| "Task archive directory unavailable")?;
        if !regular(&self.root, true) { return Err("Task archive directory invalid".into()); }
        Ok(())
    }
    pub(super) fn create(&self, task: &mut Task) -> Result<(), String> {
        self.prepare()?;
        if !valid_id(&task.id) { return Err("Invalid task ID".into()); }
        let dir = self.root.join(&task.id);
        fs::create_dir(&dir).map_err(|_| "Cannot create task archive")?;
        let result = (|| {
            let lease = acquire(&dir.join("lease"), true).map_err(|_| "Cannot acquire task archive")?;
            task.stdout.disk = Some(DiskStream::create(dir.join("stdout.bin")).map_err(|_| "Cannot create task output")?);
            task.stderr.disk = Some(DiskStream::create(dir.join("stderr.bin")).map_err(|_| "Cannot create task output")?);
            let record = Record { dir: dir.clone(), scope: self.scope.clone(), lease: Some(lease) };
            record.save(task)?;
            task.archive = Some(record);
            Ok(())
        })();
        if result.is_err() {
            task.stdout.disk.take(); task.stderr.disk.take();
            // Only files created by this attempt, never arbitrary recursive removal.
            let _ = remove_record(&dir);
        }
        result
    }

    // Called at workspace/channel activation and before a new execution.
    // Unknown live leases (e.g. a previous gateway still cancelling) prohibit
    // starting any new task until they settle; never fabricate a terminal state.
    pub(super) fn scan(&self, reserve: bool) -> Result<Scan, String> {
        self.prepare()?;
        let mut rows = Vec::new();
        let mut busy = false;
        let mut evicted = Vec::new();
        let now = now_unix_ms();
        for entry in fs::read_dir(&self.root).map_err(|_| "Task archive scan failed")? {
            let entry = entry.map_err(|_| "Task archive scan failed")?;
            let id = entry.file_name().to_string_lossy().into_owned();
            if !valid_id(&id) { continue; }
            let dir = entry.path();
            if !regular(&dir, true) { return Err("Task archive entry invalid".into()); }
            let lease_path = dir.join("lease");
            let meta_path = dir.join("task.json");
            // A crash before committing the first metadata cannot have started
            // the worker. Reap only a known, inactive partial record.
            if !meta_path.exists() {
                if lease_path.exists() {
                    if !regular(&lease_path, false) {return Err("Task archive lease invalid".into());}
                    let Ok(lease)=acquire(&lease_path,false) else {busy=true;continue};
                    drop(lease);
                }
                remove_record(&dir)?;
                evicted.push(id);
                continue;
            }
            if !regular(&lease_path, false) { return Err("Task archive lease invalid".into()); }
            let Ok(lease) = acquire(&lease_path, false) else { busy = true; continue };
            if !regular(&meta_path, false) || fs::metadata(&meta_path).map_err(|_| "Task archive metadata unavailable")?.len() > META_LIMIT {
                return Err("Task archive metadata invalid".into());
            }
            let meta: Metadata = serde_json::from_slice(&fs::read(&meta_path).map_err(|_| "Task archive metadata unavailable")?)
                .map_err(|_| "Task archive metadata invalid")?;
            if meta.version != 1 || meta.id != id || !digest(&meta.scope) || !digest(&meta.owner)
                || meta.request_key.len() > 128 || meta.preset.len() > 128 || meta.shell_fingerprint.as_deref().is_some_and(|v|!digest(v)) {
                return Err("Task archive metadata invalid".into());
            }
            let stdout = DiskStream::reopen(dir.join("stdout.bin"), meta.stdout_failed)?;
            let stderr = DiskStream::reopen(dir.join("stderr.bin"), meta.stderr_failed)?;
            let mut task = Task {
                id: meta.id, owner: meta.owner, request_key: meta.request_key, preset: meta.preset, shell_fingerprint: meta.shell_fingerprint,
                timeout_seconds: meta.timeout_seconds, created_at_ms: meta.created_at_ms,
                started_at_ms: meta.started_at_ms, finished_at_ms: meta.finished_at_ms,
                state: meta.state, exit_code: meta.exit_code, error: meta.error,
                cancel: Arc::new(AtomicBool::new(false)),
                stdout: Stream::from_disk(stdout, meta.stdout_total),
                stderr: Stream::from_disk(stderr, meta.stderr_total),
                archive: Some(Record { dir: dir.clone(), scope: meta.scope.clone(), lease: Some(lease) }),
                archive_error: false,
            };
            if !task.state.terminal() {
                task.settle(State::Interrupted, None, Some("Application or runtime stopped before task completion; command not replayed".into()));
                if task.archive_error { return Err("Could not persist interrupted task state".into()); }
            } else if let Some(record) = &mut task.archive { record.release(); }
            let time = task.finished_at_ms.unwrap_or(task.created_at_ms);
            if now.saturating_sub(time) >= RETENTION_MS {
                drop(task);
                remove_record(&dir)?;
                evicted.push(id);
            } else { rows.push((time, id, dir, meta.scope == self.scope, task)); }
        }
        rows.sort_by(|a,b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let keep = MAX_RECORDS - usize::from(reserve);
        if !busy {
            while rows.len() > keep {
                let (_, id, dir, _, task) = rows.remove(0);
                drop(task);
                remove_record(&dir)?;
                evicted.push(id);
            }
        }
        Ok(Scan { tasks: rows.into_iter().filter_map(|(_,_,_,same,task)| same.then_some(task)).collect(), busy, evicted })
    }
}

fn remove_record(dir: &Path) -> Result<(), String> {
    if !regular(dir, true) { return Err("Task archive deletion refused".into()); }
    let entries = fs::read_dir(dir).map_err(|_| "Task archive cleanup failed")?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| "Task archive cleanup failed")?;
        if !FILES.contains(&entry.file_name().to_string_lossy().as_ref()) || !regular(&entry.path(), false) {
            return Err("Task archive deletion refused for unknown file".into());
        }
        files.push(entry.path());
    }
    for file in files { fs::remove_file(file).map_err(|_| "Task archive cleanup failed")?; }
    fs::remove_dir(dir).map_err(|_| "Task archive cleanup failed".into())
}
