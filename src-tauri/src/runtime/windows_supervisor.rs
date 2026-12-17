use std::ffi::{OsStr, OsString, c_void};
use std::fmt;
use std::io::Read;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
    GetProcessTimes, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
    OpenThread, STARTUPINFOEXW, STARTUPINFOW, THREAD_SUSPEND_RESUME, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

mod bounded;
mod win32_helpers;

pub use bounded::run_bounded_command;
pub(crate) use win32_helpers::spawn_in_kill_on_close_job;
use win32_helpers::*;

const FORCED_EXIT_CODE: u32 = 0x4C42_0004;
const BOUNDED_TIMEOUT_EXIT_CODE: u32 = 0x4C42_0005;
const FORCED_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BOUNDED_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BOUNDED_COMMAND_OUTPUT: usize = 1024 * 1024;
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProcessGeneration(u64);

impl ProcessGeneration {
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Reconstructs generation metadata read from persisted diagnostic state.
    /// This does not grant process ownership; Job handles remain authoritative.
    pub const fn from_persisted_value(value: u64) -> Self {
        Self(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSnapshot {
    pub role: String,
    pub pid: u32,
    pub generation: ProcessGeneration,
    pub creation_time_100ns: u64,
    pub started_at: SystemTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotDisposition {
    CurrentGeneration,
    StaleGeneration,
    ProcessIdentityMismatch,
}

pub fn classify_persisted_snapshot(
    current: &ProcessSnapshot,
    persisted: &ProcessSnapshot,
) -> SnapshotDisposition {
    if current.generation != persisted.generation {
        return SnapshotDisposition::StaleGeneration;
    }
    if current.pid != persisted.pid
        || current.creation_time_100ns != persisted.creation_time_100ns
        || current.role != persisted.role
    {
        return SnapshotDisposition::ProcessIdentityMismatch;
    }
    SnapshotDisposition::CurrentGeneration
}

pub struct ManagedProcessSpec {
    role: String,
    executable: PathBuf,
    args: Vec<OsString>,
    current_dir: Option<PathBuf>,
    environment: Vec<(OsString, SecretEnvironmentValue)>,
    environment_removals: Vec<OsString>,
}

impl fmt::Debug for ManagedProcessSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let environment_keys = self
            .environment
            .iter()
            .map(|(key, _)| key.to_string_lossy())
            .collect::<Vec<_>>();
        let environment_removed_keys = self
            .environment_removals
            .iter()
            .map(|key| key.to_string_lossy())
            .collect::<Vec<_>>();
        f.debug_struct("ManagedProcessSpec")
            .field("role", &self.role)
            .field("executable", &self.executable)
            .field("args", &self.args)
            .field("current_dir", &self.current_dir)
            .field("environment_keys", &environment_keys)
            .field("environment_removed_keys", &environment_removed_keys)
            .finish()
    }
}

struct SecretEnvironmentValue(Vec<u16>);

impl SecretEnvironmentValue {
    fn from_str(value: &str) -> Result<Self, SupervisorError> {
        let wide = OsStr::new(value).encode_wide().collect::<Vec<_>>();
        if wide.contains(&0) {
            return Err(SupervisorError::InvalidSpec(
                "environment value contains NUL",
            ));
        }
        Ok(Self(wide))
    }
}

impl Drop for SecretEnvironmentValue {
    fn drop(&mut self) {
        for value in &mut self.0 {
            unsafe { std::ptr::write_volatile(value, 0) };
        }
    }
}

struct EnvironmentBlock(Vec<u16>);

impl EnvironmentBlock {
    fn as_ptr(&self) -> *const c_void {
        self.0.as_ptr().cast()
    }
}

impl Drop for EnvironmentBlock {
    fn drop(&mut self) {
        for value in &mut self.0 {
            unsafe { std::ptr::write_volatile(value, 0) };
        }
    }
}

impl ManagedProcessSpec {
    pub fn new(
        role: impl Into<String>,
        executable: impl Into<PathBuf>,
    ) -> Result<Self, SupervisorError> {
        let role = role.into();
        if role.trim().is_empty() {
            return Err(SupervisorError::InvalidSpec("empty process role"));
        }
        let executable = executable.into();
        if executable.as_os_str().is_empty() {
            return Err(SupervisorError::InvalidSpec("empty executable path"));
        }
        Ok(Self {
            role,
            executable,
            args: Vec::new(),
            current_dir: None,
            environment: Vec::new(),
            environment_removals: Vec::new(),
        })
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn current_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(path.into());
        self
    }

    pub fn env(mut self, key: &str, value: &str) -> Result<Self, SupervisorError> {
        validate_environment_name(key)?;
        let key = OsString::from(key);
        let value = SecretEnvironmentValue::from_str(value)?;
        self.environment_removals
            .retain(|candidate| !env_names_equal(candidate, &key));
        if let Some(existing) = self
            .environment
            .iter_mut()
            .find(|(candidate, _)| env_names_equal(candidate, &key))
        {
            *existing = (key, value);
        } else {
            self.environment.push((key, value));
        }
        Ok(self)
    }

    pub fn env_remove(mut self, key: &str) -> Result<Self, SupervisorError> {
        validate_environment_name(key)?;
        let key = OsString::from(key);
        self.environment
            .retain(|(candidate, _)| !env_names_equal(candidate, &key));
        if !self
            .environment_removals
            .iter()
            .any(|candidate| env_names_equal(candidate, &key))
        {
            self.environment_removals.push(key);
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopDisposition {
    AlreadyStopped,
    Graceful,
    Forced,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedCommandOutput {
    pub exit_code: u32,
    pub output: Vec<u8>,
    pub truncated: bool,
    pub timed_out: bool,
}

#[derive(Debug)]
pub enum SupervisorError {
    InvalidSpec(&'static str),
    WindowsApi { operation: &'static str, code: u32 },
    ResumeFailed,
    UnexpectedWaitStatus { status: u32 },
    ForcedTerminationDidNotDrain { remaining_processes: u32 },
    RootProcessDidNotSignalAfterStop,
}

impl fmt::Display for SupervisorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSpec(message) => write!(f, "invalid managed process spec: {message}"),
            Self::WindowsApi { operation, code } => {
                write!(f, "Windows API {operation} failed with code {code}")
            }
            Self::ResumeFailed => f.write_str("ResumeThread failed after Job assignment"),
            Self::UnexpectedWaitStatus { status } => {
                write!(
                    f,
                    "WaitForSingleObject returned unexpected status {status:#x}"
                )
            }
            Self::ForcedTerminationDidNotDrain {
                remaining_processes,
            } => write!(
                f,
                "owned Job still contains {remaining_processes} process(es) after forced termination"
            ),
            Self::RootProcessDidNotSignalAfterStop => {
                f.write_str("owned root process did not signal after process tree stop")
            }
        }
    }
}

impl std::error::Error for SupervisorError {}

pub struct WindowsProcessSupervisor {
    job: HANDLE,
    process: HANDLE,
    snapshot: ProcessSnapshot,
    stopped: bool,
}

unsafe impl Send for WindowsProcessSupervisor {}

impl WindowsProcessSupervisor {
    pub fn spawn(spec: &ManagedProcessSpec) -> Result<Self, SupervisorError> {
        let job = create_kill_on_close_job()?;
        let mut command_line = build_command_line(&spec.executable, &spec.args);
        let application = wide_null(spec.executable.as_os_str());
        let environment = build_environment_block(&spec.environment, &spec.environment_removals);
        let creation_flags = CREATE_SUSPENDED
            | CREATE_NO_WINDOW
            | if environment.is_some() {
                CREATE_UNICODE_ENVIRONMENT
            } else {
                0
            };
        let environment_ptr = environment
            .as_ref()
            .map_or(null(), EnvironmentBlock::as_ptr);
        let current_directory = spec
            .current_dir
            .as_ref()
            .map(|path| wide_null(path.as_os_str()));
        let current_directory_ptr = current_directory
            .as_ref()
            .map_or(null(), |value| value.as_ptr());

        let mut startup: STARTUPINFOW = unsafe { zeroed() };
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        let mut process_info: PROCESS_INFORMATION = unsafe { zeroed() };

        let created = unsafe {
            CreateProcessW(
                application.as_ptr(),
                command_line.as_mut_ptr(),
                null(),
                null(),
                0,
                creation_flags,
                environment_ptr,
                current_directory_ptr,
                &startup,
                &mut process_info,
            )
        };
        if created == 0 {
            let error = last_error("CreateProcessW");
            unsafe { CloseHandle(job) };
            return Err(error);
        }

        let assign_ok = unsafe { AssignProcessToJobObject(job, process_info.hProcess) };
        if assign_ok == 0 {
            let error = last_error("AssignProcessToJobObject");
            unsafe {
                TerminateProcess(process_info.hProcess, FORCED_EXIT_CODE);
                CloseHandle(process_info.hThread);
                CloseHandle(process_info.hProcess);
                CloseHandle(job);
            }
            return Err(error);
        }

        let creation_time_100ns = match process_creation_time(process_info.hProcess) {
            Ok(value) => value,
            Err(error) => {
                unsafe {
                    TerminateJobObject(job, FORCED_EXIT_CODE);
                    CloseHandle(process_info.hThread);
                    CloseHandle(process_info.hProcess);
                    CloseHandle(job);
                }
                return Err(error);
            }
        };

        if unsafe { ResumeThread(process_info.hThread) } == u32::MAX {
            unsafe {
                TerminateJobObject(job, FORCED_EXIT_CODE);
                CloseHandle(process_info.hThread);
                CloseHandle(process_info.hProcess);
                CloseHandle(job);
            }
            return Err(SupervisorError::ResumeFailed);
        }
        unsafe { CloseHandle(process_info.hThread) };

        let generation = ProcessGeneration(NEXT_GENERATION.fetch_add(1, Ordering::Relaxed));
        Ok(Self {
            job,
            process: process_info.hProcess,
            snapshot: ProcessSnapshot {
                role: spec.role.clone(),
                pid: process_info.dwProcessId,
                generation,
                creation_time_100ns,
                started_at: SystemTime::now(),
            },
            stopped: false,
        })
    }

    pub const fn snapshot(&self) -> &ProcessSnapshot {
        &self.snapshot
    }

    pub fn reconcile_persisted(&self, persisted: &ProcessSnapshot) -> SnapshotDisposition {
        classify_persisted_snapshot(&self.snapshot, persisted)
    }

    pub fn active_processes(&self) -> Result<u32, SupervisorError> {
        if self.stopped {
            return Ok(0);
        }
        query_active_processes(self.job)
    }

    pub fn root_is_running(&self) -> Result<bool, SupervisorError> {
        if self.stopped {
            return Ok(false);
        }
        let wait = unsafe { WaitForSingleObject(self.process, 0) };
        match wait {
            WAIT_TIMEOUT => Ok(true),
            WAIT_OBJECT_0 => Ok(false),
            WAIT_FAILED => Err(last_error("WaitForSingleObject")),
            status => Err(SupervisorError::UnexpectedWaitStatus { status }),
        }
    }

    pub fn stop_with<F>(
        &mut self,
        graceful_timeout: Duration,
        request_graceful: F,
    ) -> Result<StopDisposition, SupervisorError>
    where
        F: FnOnce(&ProcessSnapshot),
    {
        if self.stopped {
            return Ok(StopDisposition::AlreadyStopped);
        }
        if self.active_processes()? == 0 {
            if !wait_for_process_exit(self.process, FORCED_DRAIN_TIMEOUT)? {
                return Err(SupervisorError::RootProcessDidNotSignalAfterStop);
            }
            self.stopped = true;
            return Ok(StopDisposition::AlreadyStopped);
        }

        request_graceful(&self.snapshot);
        if wait_for_job_empty(self.job, graceful_timeout)? {
            if !wait_for_process_exit(self.process, FORCED_DRAIN_TIMEOUT)? {
                return Err(SupervisorError::RootProcessDidNotSignalAfterStop);
            }
            self.stopped = true;
            return Ok(StopDisposition::Graceful);
        }

        if unsafe { TerminateJobObject(self.job, FORCED_EXIT_CODE) } == 0 {
            return Err(last_error("TerminateJobObject"));
        }
        if !wait_for_job_empty(self.job, FORCED_DRAIN_TIMEOUT)? {
            return Err(SupervisorError::ForcedTerminationDidNotDrain {
                remaining_processes: query_active_processes(self.job)?,
            });
        }
        if !wait_for_process_exit(self.process, FORCED_DRAIN_TIMEOUT)? {
            return Err(SupervisorError::RootProcessDidNotSignalAfterStop);
        }
        self.stopped = true;
        Ok(StopDisposition::Forced)
    }

    pub fn force_stop(&mut self) -> Result<StopDisposition, SupervisorError> {
        self.stop_with(Duration::ZERO, |_| {})
    }
}

impl Drop for WindowsProcessSupervisor {
    fn drop(&mut self) {
        unsafe {
            if !self.job.is_null() {
                CloseHandle(self.job);
                self.job = null_mut();
            }
            if !self.process.is_null() {
                CloseHandle(self.process);
                self.process = null_mut();
            }
        }
    }
}


#[cfg(test)]
mod tests;
