#[cfg(not(debug_assertions))]
use std::ffi::OsString;
use std::ffi::{OsStr, c_void};
use std::fmt;
#[cfg(debug_assertions)]
use std::fs::{File, OpenOptions};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
#[cfg(not(debug_assertions))]
use std::os::windows::ffi::OsStringExt;
#[cfg(debug_assertions)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
#[cfg(any(not(debug_assertions), test))]
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GENERIC_ALL};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
#[cfg(any(not(debug_assertions), test))]
use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
};
#[cfg(any(not(debug_assertions), test))]
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, INHERIT_ONLY_ACE,
    OWNER_SECURITY_INFORMATION,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
    TokenElevation, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_SHARE_READ,
    FlushFileBuffers, OPEN_EXISTING, ReadFile, WriteFile,
};
#[cfg(any(not(debug_assertions), test))]
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_APPEND_DATA, FILE_DELETE_CHILD,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
    FILE_WRITE_DATA, FILE_WRITE_EA,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessId, OpenProcessToken, TerminateProcess, WaitForSingleObject,
};
#[cfg(not(debug_assertions))]
use windows_sys::Win32::UI::Shell::{CSIDL_PROGRAM_FILES, SHGFP_TYPE_CURRENT, SHGetFolderPathW};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};

use super::protocol::is_valid_broker_pipe_name;
use super::{MAX_BROKER_FRAME_BYTES, SESSION_NONCE_BYTES, SessionNonce};

mod install_security;
mod named_pipe;

pub use named_pipe::{NamedPipeClient, NamedPipeConnection, NamedPipeServer};
use install_security::*;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PIPE_BUFFER_BYTES: u32 = MAX_BROKER_FRAME_BYTES as u32 + 4;
const PIPE_ACCESS_DUPLEX_MODE: u32 = 0x0000_0003;
#[cfg(any(not(debug_assertions), test))]
const ACCESS_ALLOWED_ACE_KIND: u8 = 0x00;
#[cfg(any(not(debug_assertions), test))]
const ACCESS_DENIED_ACE_KIND: u8 = 0x01;
#[cfg(any(not(debug_assertions), test))]
const DELETE_ACCESS: u32 = 0x0001_0000;
#[cfg(any(not(debug_assertions), test))]
const WRITE_DAC_ACCESS: u32 = 0x0004_0000;
#[cfg(any(not(debug_assertions), test))]
const WRITE_OWNER_ACCESS: u32 = 0x0008_0000;
#[cfg(any(not(debug_assertions), test))]
const TRUSTED_INSTALL_MUTATION_SIDS: [&str; 5] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    "S-1-3-0",
    "S-1-3-4",
];
#[cfg(any(not(debug_assertions), test))]
const INSTALL_MUTATION_MASK: u32 = GENERIC_ALL
    | GENERIC_WRITE
    | DELETE_ACCESS
    | WRITE_DAC_ACCESS
    | WRITE_OWNER_ACCESS
    | FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_WRITE_ATTRIBUTES
    | FILE_ADD_FILE
    | FILE_ADD_SUBDIRECTORY
    | FILE_DELETE_CHILD;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivilegeIpcError {
    RandomUnavailable,
    CurrentUserSidUnavailable,
    SecurityDescriptorUnavailable,
    PipeCreateFailed(u32),
    PipeConnectFailed(u32),
    UnauthorizedPeer { expected_pid: u32, actual_pid: u32 },
    Disconnected,
    IoFailed { operation: &'static str, code: u32 },
    EmptyFrame,
    OversizedFrame,
}

impl fmt::Display for PrivilegeIpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RandomUnavailable => f.write_str("secure random generation unavailable"),
            Self::CurrentUserSidUnavailable => f.write_str("current user SID unavailable"),
            Self::SecurityDescriptorUnavailable => {
                f.write_str("pipe security descriptor unavailable")
            }
            Self::PipeCreateFailed(code) => {
                write!(f, "named pipe creation failed with code {code}")
            }
            Self::PipeConnectFailed(code) => {
                write!(f, "named pipe connection failed with code {code}")
            }
            Self::UnauthorizedPeer {
                expected_pid,
                actual_pid,
            } => write!(
                f,
                "named pipe peer mismatch: expected pid {expected_pid}, got {actual_pid}"
            ),
            Self::Disconnected => f.write_str("named pipe disconnected"),
            Self::IoFailed { operation, code } => {
                write!(f, "named pipe {operation} failed with code {code}")
            }
            Self::EmptyFrame => f.write_str("named pipe frame is empty"),
            Self::OversizedFrame => f.write_str("named pipe frame exceeds limit"),
        }
    }
}

impl std::error::Error for PrivilegeIpcError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UacLaunchError {
    InvalidBrokerExecutable,
    InvalidLaunchContext,
    UacDenied,
    LaunchFailed(u32),
}

impl fmt::Display for UacLaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBrokerExecutable => f.write_str("privileged broker executable is invalid"),
            Self::InvalidLaunchContext => {
                f.write_str("privileged broker launch context is invalid")
            }
            Self::UacDenied => f.write_str("privileged broker UAC request was denied"),
            Self::LaunchFailed(code) => {
                write!(f, "privileged broker launch failed with code {code}")
            }
        }
    }
}

impl std::error::Error for UacLaunchError {}

pub struct ElevatedBrokerProcess {
    handle: HANDLE,
    pid: u32,
    executable: PathBuf,
}

impl fmt::Debug for ElevatedBrokerProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ElevatedBrokerProcess")
            .field("pid", &self.pid)
            .field("executable", &self.executable)
            .finish()
    }
}

impl ElevatedBrokerProcess {
    pub const fn pid(&self) -> u32 {
        self.pid
    }
    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn is_running(&self) -> Result<bool, UacLaunchError> {
        match unsafe { WaitForSingleObject(self.handle, 0) } {
            WAIT_TIMEOUT => Ok(true),
            WAIT_OBJECT_0 => Ok(false),
            _ => Err(UacLaunchError::LaunchFailed(last_error_code())),
        }
    }

    pub fn wait_for_exit(&self, timeout: Duration) -> Result<bool, UacLaunchError> {
        let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        match unsafe { WaitForSingleObject(self.handle, timeout_ms) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(UacLaunchError::LaunchFailed(last_error_code())),
        }
    }

    pub fn terminate(&mut self) -> Result<(), UacLaunchError> {
        if unsafe { TerminateProcess(self.handle, 0x4C42_1203) } == 0 {
            Err(UacLaunchError::LaunchFailed(last_error_code()))
        } else {
            Ok(())
        }
    }
}

// Win32 kernel handles are process-wide rather than thread-affine. Ownership moves as a unit.
unsafe impl Send for ElevatedBrokerProcess {}

impl Drop for ElevatedBrokerProcess {
    fn drop(&mut self) {
        if self.is_running().unwrap_or(false) {
            let _ = self.terminate();
            let _ = self.wait_for_exit(Duration::from_secs(5));
        }
        close_if_valid(&mut self.handle);
    }
}

pub fn launch_broker_with_explicit_uac(
    broker_executable: &Path,
    pipe_name: &str,
    generation: u64,
) -> Result<ElevatedBrokerProcess, UacLaunchError> {
    let trusted_broker = validate_broker_executable_for_current_install(broker_executable)?;
    #[cfg(debug_assertions)]
    let _development_pin = pin_development_broker(&trusted_broker)?;
    let parameters = build_uac_parameters(pipe_name, generation)?;
    let verb = wide_null(OsStr::new("runas"));
    let executable = wide_null(trusted_broker.as_os_str());
    let parameters = wide_null(OsStr::new(&parameters));
    let mut info: SHELLEXECUTEINFOW = unsafe { zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = executable.as_ptr();
    info.lpParameters = parameters.as_ptr();
    info.nShow = 0;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let code = last_error_code();
        return Err(if code == ERROR_CANCELLED {
            UacLaunchError::UacDenied
        } else {
            UacLaunchError::LaunchFailed(code)
        });
    }
    if info.hProcess.is_null() {
        return Err(UacLaunchError::LaunchFailed(0));
    }
    let pid = unsafe { GetProcessId(info.hProcess) };
    if pid == 0 {
        let code = last_error_code();
        unsafe { CloseHandle(info.hProcess) };
        return Err(UacLaunchError::LaunchFailed(code));
    }
    Ok(ElevatedBrokerProcess {
        handle: info.hProcess,
        pid,
        executable: trusted_broker,
    })
}

pub fn current_process_is_elevated() -> Result<bool, UacLaunchError> {
    let mut token: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(UacLaunchError::LaunchFailed(last_error_code()));
    }
    let result = (|| {
        let mut elevation: TOKEN_ELEVATION = unsafe { zeroed() };
        let mut bytes_returned = 0u32;
        if unsafe {
            GetTokenInformation(
                token,
                TokenElevation,
                (&raw mut elevation).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut bytes_returned,
            )
        } == 0
        {
            return Err(UacLaunchError::LaunchFailed(last_error_code()));
        }
        Ok(elevation.TokenIsElevated != 0)
    })();
    unsafe { CloseHandle(token) };
    result
}

pub fn random_session_nonce() -> Result<SessionNonce, PrivilegeIpcError> {
    let mut bytes = [0u8; SESSION_NONCE_BYTES];
    fill_random(&mut bytes)?;
    Ok(SessionNonce::from_bytes(bytes))
}

fn fill_random(bytes: &mut [u8]) -> Result<(), PrivilegeIpcError> {
    let status = unsafe {
        BCryptGenRandom(
            null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(PrivilegeIpcError::RandomUnavailable)
    }
}

fn current_user_sid_string() -> Result<String, PrivilegeIpcError> {
    let mut token: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(PrivilegeIpcError::CurrentUserSidUnavailable);
    }
    let result = (|| {
        let mut bytes_needed = 0u32;
        unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut bytes_needed) };
        if bytes_needed == 0 {
            return Err(PrivilegeIpcError::CurrentUserSidUnavailable);
        }
        let mut buffer = vec![0u8; bytes_needed as usize];
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                bytes_needed,
                &mut bytes_needed,
            )
        } == 0
        {
            return Err(PrivilegeIpcError::CurrentUserSidUnavailable);
        }
        let token_user = unsafe { &*(buffer.as_ptr().cast::<TOKEN_USER>()) };
        let mut sid_text: *mut u16 = null_mut();
        if unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut sid_text) } == 0
            || sid_text.is_null()
        {
            return Err(PrivilegeIpcError::CurrentUserSidUnavailable);
        }
        let text = unsafe { wide_ptr_to_string(sid_text) };
        unsafe { LocalFree(sid_text.cast()) };
        Ok(text)
    })();
    unsafe { CloseHandle(token) };
    result
}

fn current_user_pipe_sddl(sid: &str) -> String {
    format!("D:P(A;;GA;;;{sid})")
}

unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
    let mut len = 0usize;
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
}

fn wide_null(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

fn close_if_valid(handle: &mut HANDLE) {
    if *handle != INVALID_HANDLE_VALUE && !handle.is_null() {
        unsafe { CloseHandle(*handle) };
        *handle = INVALID_HANDLE_VALUE;
    }
}

fn last_error_code() -> u32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(-1) as u32
}


#[cfg(test)]
mod tests;
