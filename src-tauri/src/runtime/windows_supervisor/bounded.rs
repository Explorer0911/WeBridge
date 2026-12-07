use super::*;

pub fn run_bounded_command(
    executable: &Path,
    args: &[OsString],
    current_dir: &Path,
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<BoundedCommandOutput, SupervisorError> {
    if !executable.is_absolute()
        || !executable.is_file()
        || is_verbatim_path(executable)
        || !current_dir.is_absolute()
        || !current_dir.is_dir()
        || is_verbatim_path(current_dir)
        || timeout.is_zero()
        || timeout > MAX_BOUNDED_COMMAND_TIMEOUT
        || max_output_bytes == 0
        || max_output_bytes > MAX_BOUNDED_COMMAND_OUTPUT
        || executable.as_os_str().encode_wide().any(|value| value == 0)
        || current_dir
            .as_os_str()
            .encode_wide()
            .any(|value| value == 0)
        || args
            .iter()
            .any(|arg| arg.encode_wide().any(|value| value == 0))
    {
        return Err(SupervisorError::InvalidSpec("invalid bounded command spec"));
    }

    let (read_handle, write_handle) = create_bounded_output_pipe()?;
    let job = match create_kill_on_close_job() {
        Ok(job) => job,
        Err(error) => {
            close_handle(read_handle);
            close_handle(write_handle);
            return Err(error);
        }
    };
    let mut command_line = build_command_line(executable, args);
    let application = wide_null(executable.as_os_str());
    let current_directory = wide_null(current_dir.as_os_str());
    let mut inherited_handles = match InheritedHandleList::new(&[write_handle]) {
        Ok(handles) => handles,
        Err(error) => {
            close_handle(read_handle);
            close_handle(write_handle);
            close_handle(job);
            return Err(error);
        }
    };
    let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdOutput = write_handle;
    startup.StartupInfo.hStdError = write_handle;
    startup.StartupInfo.hStdInput = null_mut();
    startup.lpAttributeList = inherited_handles.as_mut_ptr();
    let mut process_info: PROCESS_INFORMATION = unsafe { zeroed() };
    let created = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_SUSPENDED | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
            null(),
            current_directory.as_ptr(),
            &startup.StartupInfo,
            &mut process_info,
        )
    };
    if created == 0 {
        let error = last_error("CreateProcessW");
        close_handle(read_handle);
        close_handle(write_handle);
        close_handle(job);
        return Err(error);
    }
    close_handle(write_handle);

    if unsafe { AssignProcessToJobObject(job, process_info.hProcess) } == 0 {
        let error = last_error("AssignProcessToJobObject");
        unsafe { TerminateProcess(process_info.hProcess, FORCED_EXIT_CODE) };
        close_handle(process_info.hThread);
        close_handle(process_info.hProcess);
        close_handle(job);
        close_handle(read_handle);
        return Err(error);
    }
    if unsafe { ResumeThread(process_info.hThread) } == u32::MAX {
        unsafe { TerminateJobObject(job, FORCED_EXIT_CODE) };
        close_handle(process_info.hThread);
        close_handle(process_info.hProcess);
        close_handle(job);
        close_handle(read_handle);
        return Err(SupervisorError::ResumeFailed);
    }
    close_handle(process_info.hThread);

    let reader_handle = read_handle as usize;
    let reader =
        thread::spawn(move || drain_bounded_output(reader_handle as HANDLE, max_output_bytes));
    let started = Instant::now();
    let timed_out = loop {
        match query_active_processes(job) {
            Ok(0) => break false,
            Ok(_) => {}
            Err(error) => {
                unsafe { TerminateJobObject(job, FORCED_EXIT_CODE) };
                let _ = wait_for_job_empty(job, FORCED_DRAIN_TIMEOUT);
                close_handle(process_info.hProcess);
                close_handle(job);
                let _ = reader.join();
                return Err(error);
            }
        }
        if started.elapsed() >= timeout {
            if unsafe { TerminateJobObject(job, BOUNDED_TIMEOUT_EXIT_CODE) } == 0 {
                let error = last_error("TerminateJobObject");
                close_handle(process_info.hProcess);
                close_handle(job);
                let _ = reader.join();
                return Err(error);
            }
            break true;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let job_empty = match wait_for_job_empty(job, FORCED_DRAIN_TIMEOUT) {
        Ok(empty) => empty,
        Err(error) => {
            unsafe { TerminateJobObject(job, FORCED_EXIT_CODE) };
            let _ = wait_for_job_empty(job, FORCED_DRAIN_TIMEOUT);
            close_handle(process_info.hProcess);
            close_handle(job);
            let _ = reader.join();
            return Err(error);
        }
    };
    if !job_empty {
        unsafe { TerminateJobObject(job, FORCED_EXIT_CODE) };
        let _ = wait_for_job_empty(job, FORCED_DRAIN_TIMEOUT);
        let remaining_processes = query_active_processes(job).unwrap_or(1);
        close_handle(process_info.hProcess);
        close_handle(job);
        let _ = reader.join();
        return Err(SupervisorError::ForcedTerminationDidNotDrain {
            remaining_processes,
        });
    }
    let process_exited = match wait_for_process_exit(process_info.hProcess, FORCED_DRAIN_TIMEOUT) {
        Ok(exited) => exited,
        Err(error) => {
            unsafe { TerminateJobObject(job, FORCED_EXIT_CODE) };
            let _ = wait_for_job_empty(job, FORCED_DRAIN_TIMEOUT);
            close_handle(process_info.hProcess);
            close_handle(job);
            let _ = reader.join();
            return Err(error);
        }
    };
    if !process_exited {
        unsafe { TerminateJobObject(job, FORCED_EXIT_CODE) };
        let _ = wait_for_job_empty(job, FORCED_DRAIN_TIMEOUT);
        close_handle(process_info.hProcess);
        close_handle(job);
        let _ = reader.join();
        return Err(SupervisorError::RootProcessDidNotSignalAfterStop);
    }
    let mut exit_code = 0u32;
    if unsafe { GetExitCodeProcess(process_info.hProcess, &mut exit_code) } == 0 {
        let error = last_error("GetExitCodeProcess");
        close_handle(process_info.hProcess);
        close_handle(job);
        let _ = reader.join();
        return Err(error);
    }
    close_handle(process_info.hProcess);
    close_handle(job);
    let (output, truncated) = reader.join().unwrap_or_else(|_| (Vec::new(), true));
    Ok(BoundedCommandOutput {
        exit_code,
        output,
        truncated,
        timed_out,
    })
}

struct InheritedHandleList {
    storage: Vec<usize>,
    _handles: Vec<HANDLE>,
    attribute_list: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl InheritedHandleList {
    fn new(handles: &[HANDLE]) -> Result<Self, SupervisorError> {
        if handles.is_empty() || handles.iter().any(|handle| handle.is_null()) {
            return Err(SupervisorError::InvalidSpec(
                "invalid inherited handle list",
            ));
        }
        let mut byte_count = 0usize;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut byte_count);
        }
        if byte_count == 0 {
            return Err(last_error("InitializeProcThreadAttributeList(size)"));
        }
        let word_count = byte_count.div_ceil(size_of::<usize>());
        let mut storage = vec![0usize; word_count];
        let owned_handles = handles.to_vec();
        let attribute_list = storage.as_mut_ptr().cast();
        if unsafe { InitializeProcThreadAttributeList(attribute_list, 1, 0, &mut byte_count) } == 0
        {
            return Err(last_error("InitializeProcThreadAttributeList"));
        }
        if unsafe {
            UpdateProcThreadAttribute(
                attribute_list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                owned_handles.as_ptr().cast(),
                std::mem::size_of_val(handles),
                null_mut(),
                null(),
            )
        } == 0
        {
            let error = last_error("UpdateProcThreadAttribute(HANDLE_LIST)");
            unsafe { DeleteProcThreadAttributeList(attribute_list) };
            return Err(error);
        }
        Ok(Self {
            storage,
            _handles: owned_handles,
            attribute_list,
        })
    }

    fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        debug_assert_eq!(self.attribute_list, self.storage.as_mut_ptr().cast());
        self.attribute_list
    }
}

impl Drop for InheritedHandleList {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.attribute_list) };
    }
}
