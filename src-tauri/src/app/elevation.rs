use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub fn current_process_is_elevated() -> std::io::Result<bool> {
    let mut token: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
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
            return Err(std::io::Error::last_os_error());
        }
        Ok(elevation.TokenIsElevated != 0)
    })();
    unsafe { CloseHandle(token) };
    result
}
