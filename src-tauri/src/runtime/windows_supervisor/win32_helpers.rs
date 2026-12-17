use super::*;

/// Keep std's executable lookup and batch-argument handling, while assigning the
/// process to a job before its primary thread can create descendants.
pub(crate) fn spawn_in_kill_on_close_job(
    command: &mut Command,
) -> Result<(Child, OwnedHandle), SupervisorError> {
    let job = unsafe { OwnedHandle::from_raw_handle(create_kill_on_close_job()?) };
    let mut child = command
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .spawn()
        .map_err(|source| SupervisorError::WindowsApi {
            operation: "Command::spawn",
            code: source.raw_os_error().unwrap_or_default() as u32,
        })?;
    let attached =
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
            Err(last_error("AssignProcessToJobObject"))
        } else {
            resume_spawned_child(child.id())
        };
    if let Err(error) = attached {
        let _ = child.kill();
        drop(job);
        let _ = child.wait();
        return Err(error);
    }
    Ok((child, job))
}

pub(super) fn resume_spawned_child(pid: u32) -> Result<(), SupervisorError> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(last_error("CreateToolhelp32Snapshot"));
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry: THREADENTRY32 = unsafe { zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    if unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) } == 0 {
        return Err(last_error("Thread32First"));
    }
    loop {
        if entry.th32OwnerProcessID == pid {
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if thread.is_null() {
                return Err(last_error("OpenThread"));
            }
            let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
            return if unsafe { ResumeThread(thread.as_raw_handle()) } == 1 {
                Ok(())
            } else {
                Err(SupervisorError::ResumeFailed)
            };
        }
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        if unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) } == 0 {
            return Err(last_error("Thread32Next"));
        }
    }
}

pub(super) fn create_kill_on_close_job() -> Result<HANDLE, SupervisorError> {
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        return Err(last_error("CreateJobObjectW"));
    }
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let ok = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &limits as *const _ as *const c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        let error = last_error("SetInformationJobObject");
        unsafe { CloseHandle(job) };
        return Err(error);
    }
    Ok(job)
}

pub(super) fn create_bounded_output_pipe() -> Result<(HANDLE, HANDLE), SupervisorError> {
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let mut read_handle: HANDLE = null_mut();
    let mut write_handle: HANDLE = null_mut();
    if unsafe { CreatePipe(&mut read_handle, &mut write_handle, &security, 0) } == 0 {
        return Err(last_error("CreatePipe"));
    }
    if unsafe { SetHandleInformation(read_handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
        let error = last_error("SetHandleInformation");
        close_handle(read_handle);
        close_handle(write_handle);
        return Err(error);
    }
    Ok((read_handle, write_handle))
}

pub(super) fn drain_bounded_output(handle: HANDLE, limit: usize) -> (Vec<u8>, bool) {
    let mut file = unsafe { std::fs::File::from_raw_handle(handle.cast()) };
    let mut retained = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut truncated = false;
    loop {
        match file.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let available = limit.saturating_sub(retained.len());
                let keep = count.min(available);
                retained.extend_from_slice(&chunk[..keep]);
                truncated |= keep < count;
            }
        }
    }
    (retained, truncated)
}

pub(super) fn close_handle(handle: HANDLE) {
    if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
        unsafe { CloseHandle(handle) };
    }
}

pub(super) fn is_verbatim_path(path: &Path) -> bool {
    let prefix = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    path.as_os_str().encode_wide().take(prefix.len()).eq(prefix)
}

pub(super) fn query_active_processes(job: HANDLE) -> Result<u32, SupervisorError> {
    let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { zeroed() };
    let ok = unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicAccountingInformation,
            &mut accounting as *mut _ as *mut c_void,
            size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(last_error("QueryInformationJobObject"));
    }
    Ok(accounting.ActiveProcesses)
}

pub(super) fn wait_for_job_empty(job: HANDLE, timeout: Duration) -> Result<bool, SupervisorError> {
    let deadline = Instant::now() + timeout;
    loop {
        if query_active_processes(job)? == 0 {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn wait_for_process_exit(process: HANDLE, timeout: Duration) -> Result<bool, SupervisorError> {
    let deadline = Instant::now() + timeout;
    loop {
        match unsafe { WaitForSingleObject(process, 0) } {
            WAIT_OBJECT_0 => return Ok(true),
            WAIT_TIMEOUT => {}
            WAIT_FAILED => return Err(last_error("WaitForSingleObject")),
            status => return Err(SupervisorError::UnexpectedWaitStatus { status }),
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn process_creation_time(process: HANDLE) -> Result<u64, SupervisorError> {
    let mut creation: FILETIME = unsafe { zeroed() };
    let mut exit: FILETIME = unsafe { zeroed() };
    let mut kernel: FILETIME = unsafe { zeroed() };
    let mut user: FILETIME = unsafe { zeroed() };
    let ok = unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return Err(last_error("GetProcessTimes"));
    }
    Ok(((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64)
}

pub(super) fn last_error(operation: &'static str) -> SupervisorError {
    SupervisorError::WindowsApi {
        operation,
        code: std::io::Error::last_os_error().raw_os_error().unwrap_or(-1) as u32,
    }
}

pub(super) fn wide_null(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

pub(super) fn env_names_equal(left: &OsStr, right: &OsStr) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

pub(super) fn validate_environment_name(key: &str) -> Result<(), SupervisorError> {
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        Err(SupervisorError::InvalidSpec("invalid environment name"))
    } else {
        Ok(())
    }
}

pub(super) fn build_environment_block(
    overrides: &[(OsString, SecretEnvironmentValue)],
    removals: &[OsString],
) -> Option<EnvironmentBlock> {
    if overrides.is_empty() && removals.is_empty() {
        return None;
    }

    enum Value<'a> {
        Inherited(OsString),
        Override(&'a SecretEnvironmentValue),
    }

    let mut entries = std::env::vars_os()
        .filter(|(key, _)| {
            !overrides
                .iter()
                .any(|(override_key, _)| env_names_equal(key, override_key))
                && !removals
                    .iter()
                    .any(|removed_key| env_names_equal(key, removed_key))
        })
        .map(|(key, value)| (key, Value::Inherited(value)))
        .collect::<Vec<_>>();
    entries.extend(
        overrides
            .iter()
            .map(|(key, value)| (key.clone(), Value::Override(value))),
    );
    entries.sort_by(|(left, _), (right, _)| {
        left.to_string_lossy()
            .to_ascii_lowercase()
            .cmp(&right.to_string_lossy().to_ascii_lowercase())
    });

    let mut block = Vec::new();
    for (key, value) in entries {
        block.extend(key.encode_wide());
        block.push('=' as u16);
        match value {
            Value::Inherited(value) => block.extend(value.encode_wide()),
            Value::Override(value) => block.extend_from_slice(&value.0),
        }
        block.push(0);
    }
    block.push(0);
    Some(EnvironmentBlock(block))
}

pub(super) fn build_command_line(executable: &Path, args: &[OsString]) -> Vec<u16> {
    let mut command = quote_windows_arg(executable.as_os_str());
    for arg in args {
        command.push(' ');
        command.push_str(&quote_windows_arg(arg));
    }
    wide_null(OsStr::new(&command))
}

pub(super) fn quote_windows_arg(arg: &OsStr) -> String {
    let text = arg.to_string_lossy();
    if !text.is_empty() && !text.chars().any(|c| c.is_whitespace() || c == '"') {
        return text.into_owned();
    }
    let mut out = String::from("\"");
    let mut slashes = 0usize;
    for ch in text.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        if ch == '"' {
            out.push_str(&"\\".repeat(slashes * 2 + 1));
            out.push('"');
            slashes = 0;
            continue;
        }
        out.push_str(&"\\".repeat(slashes));
        slashes = 0;
        out.push(ch);
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}
