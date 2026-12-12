use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use super::{
    GIT_TIMEOUT, Gateway, GitDiffArgs, GitLogArgs, MAX_GIT_OUTPUT_BYTES, MAX_PRESET_OUTPUT_BYTES,
    MAX_SHELL_OUTPUT_BYTES, PRESET_TIMEOUT, PresetCommand, has_valid_segments, is_secret_path,
    output::format_output, rpc_ok, tool_error, tool_result, valid_dir_arg,
};
use super::super::{
    HttpReply,
    config_and_state::{CommandDetails, CommandLog},
};

pub(crate) struct ShellConcurrencyGate {
    active: Mutex<usize>,
    limit: usize,
}

pub(crate) struct ShellSlotGuard<'a> {
    gate: &'a ShellConcurrencyGate,
}

impl ShellConcurrencyGate {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            active: Mutex::new(0),
            limit: limit.max(1),
        }
    }

    pub(crate) fn try_acquire(&self) -> Option<ShellSlotGuard<'_>> {
        let mut active = self.active.lock().ok()?;
        if *active >= self.limit {
            return None;
        }
        *active += 1;
        Some(ShellSlotGuard { gate: self })
    }
}

impl Drop for ShellSlotGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.gate.active.lock() {
            *active = active.saturating_sub(1);
        }
    }
}

#[derive(Clone)]
pub(crate) struct ShellCommand {
    pub(crate) command: String,
    pub(crate) cwd_display: String,
    pub(crate) cwd_path: PathBuf,
    pub(crate) timeout: Duration,
}

pub(crate) struct ApprovedShellJob {
    pub(crate) id: String,
    pub(crate) shell: ShellCommand,
    pub(crate) cancelled: Arc<AtomicBool>,
    pub(crate) slots: Arc<ShellConcurrencyGate>,
}

pub(super) struct GitCommand {
    name: &'static str,
    output_key: &'static str,
    args: Vec<String>,
}

pub(super) enum CommandKind {
    Git(GitCommand),
    Preset(PresetCommand, Arc<Mutex<()>>),
    Shell(ShellCommand, Arc<ShellConcurrencyGate>),
}

pub(crate) enum RpcDispatch {
    Reply(HttpReply),
    Command(DeferredCommand),
}

pub(crate) struct DeferredCommand {
    pub(super) id: Value,
    pub(super) root: PathBuf,
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) kind: CommandKind,
}

impl DeferredCommand {
    pub(crate) fn execute(
        self,
        stopping: &AtomicBool,
        on_log: &dyn Fn(&str),
        on_command: &CommandLog<'_>,
    ) -> HttpReply {
        let cancelled =
            || stopping.load(Ordering::Acquire) || self.cancelled.load(Ordering::Acquire);
        let result = match self.kind {
            CommandKind::Git(command) => execute_git(&self.root, command, &cancelled, on_log),
            CommandKind::Preset(preset, slot) => match slot.try_lock() {
                Ok(_guard) => execute_preset(&self.root, &preset, &cancelled, on_command),
                Err(_) => tool_error("Another preset command is running"),
            },
            CommandKind::Shell(shell, slots) => match slots.try_acquire() {
                Some(_guard) => execute_powershell(&shell, &cancelled, on_command),
                None => tool_error("Too many concurrent PowerShell commands (max 2)"),
            },
        };
        rpc_ok(&self.id, result)
    }
}

pub(super) fn git_command(name: &str, args: &Value) -> Result<GitCommand, &'static str> {
    let args = if args.is_null() {
        json!({})
    } else {
        args.clone()
    };
    let (name, output_key, mut git_args, path) = match name {
        "git_status" => (
            "git_status",
            "output",
            vec!["status".into(), "--short".into(), "--branch".into()],
            None,
        ),
        "git_diff" => {
            let parsed = serde_json::from_value::<GitDiffArgs>(args)
                .map_err(|_| "Invalid git_diff arguments")?;
            let mut git_args = vec!["diff".into(), "--no-color".into()];
            if parsed.staged.unwrap_or(false) {
                git_args.push("--cached".into());
            }
            if parsed.stat_only.unwrap_or(false) {
                git_args.push("--stat".into());
            }
            ("git_diff", "diff", git_args, parsed.path)
        }
        "git_log" => {
            let parsed = serde_json::from_value::<GitLogArgs>(args)
                .map_err(|_| "Invalid git_log arguments")?;
            let limit = parsed.limit.unwrap_or(15).clamp(1, 50);
            let git_args = vec![
                "log".into(),
                "-n".into(),
                limit.to_string(),
                "--date=short".into(),
                "--pretty=format:%h %ad %an | %s".into(),
            ];
            ("git_log", "log", git_args, parsed.path)
        }
        _ => return Err("Unknown Git tool"),
    };
    if let Some(path) = path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        if !has_valid_segments(path) || is_secret_path(path) {
            return Err("Path is restricted or unsupported");
        }
        git_args.extend(["--".into(), path.into()]);
    } else if name == "git_diff" {
        git_args.extend(
            [
                "--",
                ".",
                ":(exclude)package-lock.json",
                ":(exclude)yarn.lock",
                ":(exclude)pnpm-lock.yaml",
                ":(exclude)Cargo.lock",
                ":(exclude)poetry.lock",
            ]
            .map(String::from),
        );
    }
    Ok(GitCommand {
        name,
        output_key,
        args: git_args,
    })
}

pub(in crate::web_bridge) type OutputObserver = Arc<dyn Fn(bool, &[u8]) + Send + Sync>;

fn read_bounded<R: Read>(
    mut reader: R,
    limit: usize,
    observer: Option<OutputObserver>,
    stderr: bool,
) -> (Vec<u8>, bool) {
    let mut truncated = false;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = reader.read(&mut chunk) {
        if n == 0 {
            break;
        }
        if let Some(observer) = &observer {
            observer(stderr, &chunk[..n]);
        }
        let take = (limit - buf.len()).min(n);
        buf.extend_from_slice(&chunk[..take]);
        truncated |= take < n;
    }
    (buf, truncated)
}

pub(in crate::web_bridge) struct CommandOutput {
    pub(in crate::web_bridge) exit_code: Option<i32>,
    pub(in crate::web_bridge) timed_out: bool,
    pub(in crate::web_bridge) cancelled: bool,
    pub(in crate::web_bridge) stdout: String,
    pub(in crate::web_bridge) stderr: String,
    pub(in crate::web_bridge) truncated: bool,
}

impl CommandOutput {
    pub(in crate::web_bridge) fn success(&self) -> bool {
        !self.timed_out && !self.cancelled && self.exit_code == Some(0)
    }
}

fn execute_git(
    root: &Path,
    git: GitCommand,
    cancelled: &dyn Fn() -> bool,
    on_log: &dyn Fn(&str),
) -> Value {
    let mut command = Command::new("git");
    command.args(&git.args);
    match run_command(
        command,
        root,
        GIT_TIMEOUT,
        MAX_GIT_OUTPUT_BYTES,
        MAX_GIT_OUTPUT_BYTES / 2,
        cancelled,
    ) {
        Ok(output) => {
            on_log(&format!("MCP 只读 Git: {}", git.name));
            let payload = json!({
                "success": output.success(),
                "exit_code": output.exit_code,
                "timed_out": output.timed_out,
                "cancelled": output.cancelled,
                "truncated": output.truncated,
                (git.output_key): output.stdout,
                "stderr": output.stderr
            });
            tool_result(payload, false)
        }
        Err(error) => tool_error(&format!("Git command failed: {error}")),
    }
}

pub(in crate::web_bridge) fn preset_command(preset: &PresetCommand) -> Command {
    let mut program = preset.command.clone();
    if cfg!(windows)
        && matches!(
            program.to_ascii_lowercase().as_str(),
            "npm" | "npx" | "pnpm" | "yarn" | "corepack",
        )
    {
        program.push_str(".cmd");
    }
    let mut command = Command::new(program);
    command.args(&preset.args);
    command
}

fn execute_preset(
    root: &Path,
    preset: &PresetCommand,
    cancelled: &dyn Fn() -> bool,
    on_command: &CommandLog<'_>,
) -> Value {
    let command = preset_command(preset);
    let display_command = format!("{command:?}");
    on_command(
        &format!("执行预设命令: {}", preset.name),
        CommandDetails {
            command: display_command.clone(),
            ..CommandDetails::default()
        },
    );
    let started = Instant::now();
    let output = match run_command(
        command,
        root,
        PRESET_TIMEOUT,
        MAX_PRESET_OUTPUT_BYTES,
        MAX_PRESET_OUTPUT_BYTES,
        cancelled,
    ) {
        Ok(output) => output,
        Err(error) => {
            on_command(
                &format!("预设命令失败: {}", preset.name),
                CommandDetails {
                    command: display_command,
                    stderr: error.to_string(),
                    ..CommandDetails::default()
                },
            );
            return tool_error(&format!("Preset '{}' failed: {error}", preset.name));
        }
    };
    let duration_ms = started.elapsed().as_millis() as u64;
    let outcome = if output.cancelled {
        ", 已取消"
    } else if output.timed_out {
        ", 超时"
    } else {
        ""
    };
    on_command(
        &format!(
            "预设命令完成: {} (code={:?}, {duration_ms}ms{outcome})",
            preset.name, output.exit_code,
        ),
        CommandDetails {
            command: display_command,
            stdout: output.stdout.clone(),
            stderr: output.stderr.clone(),
            truncated: output.truncated,
        },
    );
    tool_result(
        json!({
            "preset": preset.name,
            "exit_code": output.exit_code,
            "success": output.success(),
            "timed_out": output.timed_out,
            "cancelled": output.cancelled,
            "duration_ms": duration_ms,
            "truncated": output.truncated,
            "stdout": output.stdout,
            "stderr": output.stderr,
        }),
        false,
    )
}

pub(crate) fn shell_log_summary(command: &str) -> String {
    let single_line: String = command
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let total = single_line.chars().count();
    if total <= 96 {
        single_line
    } else {
        let prefix: String = single_line.chars().take(96).collect();
        format!("{prefix}…")
    }
}

pub(super) fn resolve_workspace_cwd(
    root: &Path,
    cwd: Option<&str>,
) -> Result<(String, PathBuf), &'static str> {
    let normalized = cwd.unwrap_or("").trim().replace('\\', "/");
    let normalized = normalized.trim_end_matches('/');
    let canon_root = fs::canonicalize(root).map_err(|_| "Workspace root is unavailable")?;
    if normalized.is_empty() || normalized == "." {
        if !canon_root.is_dir() {
            return Err("Workspace root is unavailable");
        }
        return Ok((".".to_owned(), canon_root));
    }
    let rel = valid_dir_arg(Some(normalized))
        .ok_or("Invalid workspace subdirectory cwd")?
        .to_owned();
    let candidate = root.join(&rel);
    let canon_candidate = fs::canonicalize(candidate).map_err(|_| "Subdirectory does not exist")?;
    if !canon_candidate.is_dir() || !canon_candidate.starts_with(&canon_root) {
        return Err("Subdirectory escapes workspace root");
    }
    Ok((rel, canon_candidate))
}

pub(super) struct ResolvedPowerShell {
    program: OsString,
    pub(super) is_pwsh: bool,
}

fn find_pwsh_in_path() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) { "pwsh.exe" } else { "pwsh" };
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    #[cfg(windows)]
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let candidate = PathBuf::from(pf)
            .join("PowerShell")
            .join("7")
            .join("pwsh.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub(super) fn resolve_powershell() -> &'static ResolvedPowerShell {
    static RESOLVED: OnceLock<ResolvedPowerShell> = OnceLock::new();
    RESOLVED.get_or_init(|| {
        if let Some(pwsh) = find_pwsh_in_path() {
            ResolvedPowerShell {
                program: pwsh.into_os_string(),
                is_pwsh: true,
            }
        } else {
            ResolvedPowerShell {
                program: OsString::from("powershell.exe"),
                is_pwsh: false,
            }
        }
    })
}

pub(in crate::web_bridge) fn powershell_command(shell: &ShellCommand) -> Command {
    let ps = resolve_powershell();
    let wrapped = format!(
        "$ProgressPreference='SilentlyContinue'; [Console]::InputEncoding=[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; $OutputEncoding=[System.Text.Encoding]::UTF8; $PSDefaultParameterValues['*:Encoding']='utf8';\n{}",
        shell.command
    );
    let mut command = Command::new(&ps.program);
    command.args(["-NoLogo", "-NoProfile", "-NonInteractive"]);
    #[cfg(windows)]
    command.args(["-ExecutionPolicy", "Bypass"]);
    command.args(["-Command", &wrapped]);
    command.env("PYTHONUTF8", "1").env("GIT_PAGER", "cat");
    command
}

fn execute_powershell_value(
    shell: &ShellCommand,
    cancelled: &dyn Fn() -> bool,
    on_command: &CommandLog<'_>,
) -> (Value, bool) {
    let summary = shell_log_summary(&shell.command);
    on_command(
        &format!("执行 PowerShell: {summary}"),
        CommandDetails {
            command: summary.clone(),
            ..CommandDetails::default()
        },
    );
    let command = powershell_command(shell);
    let started = Instant::now();
    let output = match run_command(
        command,
        &shell.cwd_path,
        shell.timeout,
        MAX_SHELL_OUTPUT_BYTES,
        MAX_SHELL_OUTPUT_BYTES,
        cancelled,
    ) {
        Ok(output) => output,
        Err(error) => {
            on_command(
                &format!("PowerShell 失败: {summary}"),
                CommandDetails {
                    command: summary.clone(),
                    stderr: error.to_string(),
                    ..CommandDetails::default()
                },
            );
            return (
                json!({
                    "state": "failed",
                    "cwd": shell.cwd_display,
                    "message": format!("PowerShell failed: {error}"),
                }),
                true,
            );
        }
    };
    let duration_ms = started.elapsed().as_millis() as u64;
    let outcome = if output.cancelled {
        ", 已取消"
    } else if output.timed_out {
        ", 超时"
    } else {
        ""
    };
    on_command(
        &format!(
            "PowerShell 完成: {summary} (code={:?}, {duration_ms}ms{outcome})",
            output.exit_code,
        ),
        CommandDetails {
            command: summary,
            stdout: output.stdout.clone(),
            stderr: output.stderr.clone(),
            truncated: output.truncated,
        },
    );
    let mut payload = serde_json::Map::new();
    payload.insert("state".into(), json!("completed"));
    payload.insert("cwd".into(), json!(shell.cwd_display));
    payload.insert("exit_code".into(), json!(output.exit_code));
    payload.insert("success".into(), json!(output.success()));
    payload.insert("duration_ms".into(), json!(duration_ms));
    if output.timed_out {
        payload.insert("timed_out".into(), json!(true));
    }
    if output.cancelled {
        payload.insert("cancelled".into(), json!(true));
    }
    if output.truncated {
        payload.insert("truncated".into(), json!(true));
    }
    payload.insert("stdout".into(), json!(output.stdout));
    if !output.stderr.is_empty() {
        payload.insert("stderr".into(), json!(output.stderr));
    }
    (Value::Object(payload), false)
}

fn execute_powershell(
    shell: &ShellCommand,
    cancelled: &dyn Fn() -> bool,
    on_command: &CommandLog<'_>,
) -> Value {
    let (value, is_error) = execute_powershell_value(shell, cancelled, on_command);
    if is_error {
        let msg = value["message"]
            .as_str()
            .unwrap_or("PowerShell execution failed");
        tool_error(msg)
    } else {
        tool_result(value, false)
    }
}

pub(crate) fn run_approved_shell(
    gateway: &Arc<Mutex<Gateway>>,
    job: ApprovedShellJob,
    stopping: &AtomicBool,
    on_command: &CommandLog<'_>,
) {
    let cancelled = || stopping.load(Ordering::Acquire) || job.cancelled.load(Ordering::Acquire);
    let result_value = match job.slots.try_acquire() {
        Some(_guard) => execute_powershell_value(&job.shell, &cancelled, on_command).0,
        None => json!({
            "state": "failed",
            "cwd": job.shell.cwd_display,
            "message": "Too many concurrent PowerShell commands (max 2)",
        }),
    };
    if let Ok(mut gw) = gateway.lock()
        && let Some(ticket) = gw.tickets.get_mut(&job.id)
    {
        ticket.result = Some(result_value);
    }
}

pub(in crate::web_bridge) fn run_command(
    command: Command,
    root: &Path,
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<CommandOutput, String> {
    run_command_observed(command, root, timeout, stdout_limit, stderr_limit, cancelled, None)
}

pub(in crate::web_bridge) fn run_command_observed(
    mut command: Command,
    root: &Path,
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: usize,
    cancelled: &dyn Fn() -> bool,
    observer: Option<OutputObserver>,
) -> Result<CommandOutput, String> {
    if cancelled() {
        return Err("Command was cancelled before execution".into());
    }
    command
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    let (mut child, job) = crate::runtime::spawn_in_kill_on_close_job(&mut command)
        .map_err(|error| error.to_string())?;
    #[cfg(not(windows))]
    let mut child = command.spawn().map_err(|error| error.to_string())?;

    let started = Instant::now();
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let out_observer = observer.clone();
    let out_reader = thread::spawn(move || read_bounded(stdout, stdout_limit * 4, out_observer, false));
    let err_reader = thread::spawn(move || read_bounded(stderr, stderr_limit * 4, observer, true));
    let (status, timed_out, was_cancelled) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (Ok(status.code()), false, false),
            Err(error) => break (Err(error), false, false),
            Ok(None) => {}
        }
        let was_cancelled = cancelled();
        let timed_out = !was_cancelled && started.elapsed() >= timeout;
        if was_cancelled || timed_out {
            break (Ok(None), timed_out, was_cancelled);
        }
        thread::sleep(Duration::from_millis(20));
    };

    // Closing the job before joining the readers also releases pipes inherited
    // by descendants whose root process exited normally.
    #[cfg(windows)]
    drop(job);
    #[cfg(not(windows))]
    if !matches!(status, Ok(Some(_))) {
        let _ = child.kill();
    }
    let _ = child.wait();
    let (stdout, out_trunc) = out_reader.join().unwrap_or_default();
    let (stderr, err_trunc) = err_reader.join().unwrap_or_default();
    let (stdout, out_clipped) = format_output(&stdout, stdout_limit);
    let (stderr, err_clipped) = format_output(&stderr, stderr_limit);
    Ok(CommandOutput {
        exit_code: status.map_err(|error| error.to_string())?,
        timed_out,
        cancelled: was_cancelled,
        stdout,
        stderr,
        truncated: out_trunc || err_trunc || out_clipped || err_clipped,
    })
}

#[cfg(test)]
mod concurrency_tests {
    use super::*;

    #[test]
    fn shell_concurrency_gate_enforces_limit_and_releases_on_drop() {
        let gate = ShellConcurrencyGate::new(2);
        let g1 = gate.try_acquire().expect("first slot");
        let g2 = gate.try_acquire().expect("second slot");
        assert!(gate.try_acquire().is_none(), "third concurrent slot must be rejected");
        drop(g1);
        let g3 = gate.try_acquire().expect("slot freed after drop");
        assert!(gate.try_acquire().is_none());
        drop(g2);
        drop(g3);
        assert!(gate.try_acquire().is_some());
    }
}

#[cfg(all(test, windows))]
mod command_tests {
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };

    #[test]
    fn command_reaps_descendants_after_root_exit_and_timeout() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let python = root.join("runtime/python/python.exe");
        for (tail, timeout, timed_out) in [
            ("", Duration::from_secs(5), false),
            ("; time.sleep(30)", Duration::from_secs(2), true),
        ] {
            let mut command = Command::new(&python);
            command.args(["-B", "-c", &format!(
                "import subprocess, sys, time; child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)']); print(child.pid, flush=True){tail}"
            )]);
            let output = run_command(command, root, timeout, 4096, 4096, &|| false).unwrap();
            assert_eq!(output.timed_out, timed_out, "{}", output.stderr);
            let pid: u32 = output.stdout.trim().parse().unwrap();
            let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            if process.is_null() {
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(ERROR_INVALID_PARAMETER as i32)
                );
            } else {
                let process = unsafe { OwnedHandle::from_raw_handle(process) };
                assert_eq!(
                    unsafe { WaitForSingleObject(process.as_raw_handle(), 1000) },
                    WAIT_OBJECT_0
                );
            }
        }
    }
}
