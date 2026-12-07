use super::*;

pub(super) fn sanitize_terminal(mut terminal: ExecutionTerminal) -> ExecutionTerminal {
    terminal.signal = terminal.signal.map(bounded_token);
    terminal.output_refs = terminal
        .output_refs
        .into_iter()
        .filter(|value| value.starts_with("lb-output-"))
        .take(MAX_OUTPUT_REFS)
        .map(bounded_token)
        .collect();
    terminal.error_code = terminal.error_code.map(bounded_token);
    terminal
}

pub(super) fn lost_terminal() -> ExecutionTerminal {
    ExecutionTerminal {
        outcome: TerminalOutcome::Lost,
        exit_code: None,
        signal: None,
        output_refs: Vec::new(),
        error_code: Some("SessionUnavailable".to_string()),
        completed_at_ms: now_unix_ms(),
    }
}

pub(super) fn migrate_legacy_state(legacy: LegacyTaskState) -> PersistedExecutionState {
    let mut executions = Vec::new();
    for (index, terminal) in legacy.terminal_commands.into_iter().enumerate() {
        executions.push(ExecutionRecord {
            id: ExecutionId::new(format!("legacy-execution-{index}")),
            task_id: TaskId::new(terminal.owner.task_id),
            public_session_id: PublicSessionId::new(terminal.owner.session_id),
            owner_session: None,
            adoption_token_hash: None,
            runtime_handle: None,
            state: ExecutionState::Terminal(sanitize_terminal(ExecutionTerminal {
                outcome: match terminal.status {
                    LegacyTerminalStatus::Completed => TerminalOutcome::Completed,
                    LegacyTerminalStatus::Failed => TerminalOutcome::Failed,
                    LegacyTerminalStatus::TimedOut => TerminalOutcome::TimedOut,
                    LegacyTerminalStatus::Cancelled => TerminalOutcome::Cancelled,
                    LegacyTerminalStatus::Lost => TerminalOutcome::Lost,
                },
                exit_code: terminal.exit_code,
                signal: terminal.signal,
                output_refs: terminal.output_refs,
                error_code: terminal.error_code,
                completed_at_ms: terminal.completed_at_ms,
            })),
            started_at_ms: terminal.completed_at_ms,
            last_observed_at_ms: terminal.completed_at_ms,
            orphaned_at_ms: None,
        });
    }
    if let Some(current) = legacy.legacy_running_command {
        if !executions
            .iter()
            .any(|execution| execution.public_session_id.as_str() == current.owner.session_id)
        {
            executions.push(ExecutionRecord {
                id: ExecutionId::new("legacy-execution-recovered"),
                task_id: TaskId::new(current.owner.task_id),
                public_session_id: PublicSessionId::new(current.owner.session_id),
                owner_session: None,
                adoption_token_hash: None,
                runtime_handle: None,
                state: ExecutionState::Terminal(lost_terminal()),
                started_at_ms: current.started_at_ms,
                last_observed_at_ms: current.started_at_ms,
                orphaned_at_ms: None,
            });
        }
    }
    PersistedExecutionState {
        version: EXECUTION_STATE_VERSION,
        executions,
    }
}

pub(super) fn trim_state(state: &mut PersistedExecutionState) {
    while state
        .executions
        .iter()
        .filter(|execution| execution.state.is_terminal())
        .count()
        > MAX_TERMINAL_EXECUTIONS
    {
        let Some(index) = state
            .executions
            .iter()
            .position(|execution| execution.state.is_terminal())
        else {
            break;
        };
        state.executions.remove(index);
    }
}

pub(super) fn default_execution_state_path(workspace: &Path) -> PathBuf {
    let base = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let mut normalized = workspace.to_string_lossy().replace('/', "\\");
    #[cfg(windows)]
    normalized.make_ascii_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    use std::fmt::Write as _;
    let mut key = String::with_capacity(32);
    for byte in &digest[..16] {
        write!(&mut key, "{byte:02x}").expect("writing to String cannot fail");
    }
    base.join("Gemini Web Bridge")
        .join("task-state")
        .join(format!("workspace-{key}.json"))
}

pub(super) fn persist_state(
    path: &Path,
    state: &PersistedExecutionState,
) -> Result<(), ExecutionRegistryError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|_| ExecutionRegistryError::Storage("create_parent"))?;
    let mut bytes = serde_json::to_vec_pretty(state)
        .map_err(|_| ExecutionRegistryError::Storage("serialize"))?;
    bytes.push(b'\n');
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("execution-state.json");
    let temp = path.with_file_name(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|_| ExecutionRegistryError::Storage("create_temp"))?;
    if file
        .write_all(&bytes)
        .and_then(|_| file.sync_all())
        .is_err()
    {
        let _ = fs::remove_file(&temp);
        return Err(ExecutionRegistryError::Storage("write_temp"));
    }
    drop(file);
    if let Err(error) = atomic_replace(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn atomic_replace(temp: &Path, target: &Path) -> Result<(), ExecutionRegistryError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }
    let temp = wide(temp);
    let target = wide(target);
    let ok = unsafe {
        MoveFileExW(
            temp.as_ptr(),
            target.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(ExecutionRegistryError::Storage("replace"))
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
pub(super) fn atomic_replace(temp: &Path, target: &Path) -> Result<(), ExecutionRegistryError> {
    fs::rename(temp, target).map_err(|_| ExecutionRegistryError::Storage("replace"))
}

pub(super) fn next_execution_id() -> ExecutionId {
    ExecutionId::new(crate::security::random_prefixed_id("lb-execution-"))
}

pub(super) fn next_adoption_token() -> AdoptionToken {
    AdoptionToken::new(crate::security::random_prefixed_id("lb-adopt-"))
}

pub(super) fn hash_adoption_token(token: &AdoptionToken) -> AdoptionTokenHash {
    let digest = Sha256::digest(token.expose().as_bytes());
    AdoptionTokenHash::new(format!("{digest:x}"))
}

pub(super) fn bounded_token(mut value: String) -> String {
    if value.len() > MAX_STABLE_TOKEN {
        value.truncate(MAX_STABLE_TOKEN);
    }
    value
}

pub(super) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
