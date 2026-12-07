use super::*;

pub struct NamedPipeServer {
    handle: HANDLE,
    name: String,
    current_user_sid: String,
}

impl fmt::Debug for NamedPipeServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NamedPipeServer")
            .field("name", &self.name)
            .field("acl", &"current-user-only")
            .finish()
    }
}

impl NamedPipeServer {
    pub fn create() -> Result<Self, PrivilegeIpcError> {
        let mut suffix = [0u8; 16];
        fill_random(&mut suffix)?;
        use std::fmt::Write as _;
        let mut suffix_text = String::with_capacity(suffix.len() * 2);
        for byte in &suffix {
            write!(&mut suffix_text, "{byte:02x}").expect("writing to String cannot fail");
        }
        let suffix = suffix_text;
        let name = format!(r"\\.\pipe\WeBridge-Privileged-{suffix}");
        let current_user_sid = current_user_sid_string()?;
        let sddl = current_user_pipe_sddl(&current_user_sid);
        let mut descriptor: *mut c_void = null_mut();
        let sddl_wide = wide_null(OsStr::new(&sddl));
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        if converted == 0 || descriptor.is_null() {
            return Err(PrivilegeIpcError::SecurityDescriptorUnavailable);
        }
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let name_wide = wide_null(OsStr::new(&name));
        let handle = unsafe {
            CreateNamedPipeW(
                name_wide.as_ptr(),
                PIPE_ACCESS_DUPLEX_MODE | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                PIPE_BUFFER_BYTES,
                PIPE_BUFFER_BYTES,
                0,
                &security,
            )
        };
        unsafe { LocalFree(descriptor) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(PrivilegeIpcError::PipeCreateFailed(last_error_code()));
        }
        Ok(Self {
            handle,
            name,
            current_user_sid,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn current_user_sid(&self) -> &str {
        &self.current_user_sid
    }

    pub fn accept_expected_client(
        mut self,
        expected_pid: u32,
    ) -> Result<NamedPipeConnection, PrivilegeIpcError> {
        let connected = unsafe { ConnectNamedPipe(self.handle, null_mut()) };
        if connected == 0 {
            let code = last_error_code();
            if code != ERROR_PIPE_CONNECTED {
                return Err(PrivilegeIpcError::PipeConnectFailed(code));
            }
        }
        let mut actual_pid = 0u32;
        if unsafe { GetNamedPipeClientProcessId(self.handle, &mut actual_pid) } == 0 {
            return Err(PrivilegeIpcError::IoFailed {
                operation: "GetNamedPipeClientProcessId",
                code: last_error_code(),
            });
        }
        if actual_pid != expected_pid {
            unsafe { DisconnectNamedPipe(self.handle) };
            return Err(PrivilegeIpcError::UnauthorizedPeer {
                expected_pid,
                actual_pid,
            });
        }
        let handle = self.handle;
        self.handle = INVALID_HANDLE_VALUE;
        Ok(NamedPipeConnection {
            handle,
            server_side: true,
        })
    }

    pub fn accept_elevated_client(
        self,
        process: &ElevatedBrokerProcess,
    ) -> Result<NamedPipeConnection, PrivilegeIpcError> {
        self.accept_expected_client(process.pid())
    }
}

impl Drop for NamedPipeServer {
    fn drop(&mut self) {
        close_if_valid(&mut self.handle);
    }
}

pub struct NamedPipeClient;

impl NamedPipeClient {
    pub fn connect(name: &str) -> Result<NamedPipeConnection, PrivilegeIpcError> {
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let name_wide = wide_null(OsStr::new(name));
        loop {
            let handle = unsafe {
                CreateFileW(
                    name_wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                return Ok(NamedPipeConnection {
                    handle,
                    server_side: false,
                });
            }
            let code = last_error_code();
            if code != ERROR_PIPE_BUSY && code != ERROR_FILE_NOT_FOUND {
                return Err(PrivilegeIpcError::PipeConnectFailed(code));
            }
            if Instant::now() >= deadline {
                return Err(PrivilegeIpcError::PipeConnectFailed(code));
            }
            unsafe { WaitNamedPipeW(name_wide.as_ptr(), 50) };
            thread::sleep(Duration::from_millis(10));
        }
    }
}

pub struct NamedPipeConnection {
    handle: HANDLE,
    server_side: bool,
}

// Win32 pipe HANDLE ownership may move between threads; higher layers serialize all I/O.
unsafe impl Send for NamedPipeConnection {}

impl fmt::Debug for NamedPipeConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NamedPipeConnection")
            .field("server_side", &self.server_side)
            .finish()
    }
}

impl NamedPipeConnection {
    pub fn write_frame(&mut self, payload: &[u8]) -> Result<(), PrivilegeIpcError> {
        if payload.is_empty() {
            return Err(PrivilegeIpcError::EmptyFrame);
        }
        if payload.len() > MAX_BROKER_FRAME_BYTES {
            return Err(PrivilegeIpcError::OversizedFrame);
        }
        self.write_all(&(payload.len() as u32).to_le_bytes())?;
        self.write_all(payload)?;
        if unsafe { FlushFileBuffers(self.handle) } == 0 {
            return Err(PrivilegeIpcError::IoFailed {
                operation: "FlushFileBuffers",
                code: last_error_code(),
            });
        }
        Ok(())
    }

    pub fn read_frame(&mut self) -> Result<Vec<u8>, PrivilegeIpcError> {
        let mut length = [0u8; 4];
        self.read_exact(&mut length)?;
        let length = u32::from_le_bytes(length) as usize;
        if length == 0 {
            return Err(PrivilegeIpcError::EmptyFrame);
        }
        if length > MAX_BROKER_FRAME_BYTES {
            return Err(PrivilegeIpcError::OversizedFrame);
        }
        let mut payload = vec![0u8; length];
        self.read_exact(&mut payload)?;
        Ok(payload)
    }

    fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), PrivilegeIpcError> {
        while !bytes.is_empty() {
            let mut written = 0u32;
            let ok = unsafe {
                WriteFile(
                    self.handle,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    &mut written,
                    null_mut(),
                )
            };
            if ok == 0 {
                return Err(PrivilegeIpcError::IoFailed {
                    operation: "WriteFile",
                    code: last_error_code(),
                });
            }
            if written == 0 {
                return Err(PrivilegeIpcError::Disconnected);
            }
            bytes = &bytes[written as usize..];
        }
        Ok(())
    }

    fn read_exact(&mut self, mut bytes: &mut [u8]) -> Result<(), PrivilegeIpcError> {
        while !bytes.is_empty() {
            let mut read = 0u32;
            let ok = unsafe {
                ReadFile(
                    self.handle,
                    bytes.as_mut_ptr(),
                    bytes.len() as u32,
                    &mut read,
                    null_mut(),
                )
            };
            if ok == 0 {
                let code = last_error_code();
                if code == ERROR_BROKEN_PIPE {
                    return Err(PrivilegeIpcError::Disconnected);
                }
                return Err(PrivilegeIpcError::IoFailed {
                    operation: "ReadFile",
                    code,
                });
            }
            if read == 0 {
                return Err(PrivilegeIpcError::Disconnected);
            }
            let (_, rest) = std::mem::take(&mut bytes).split_at_mut(read as usize);
            bytes = rest;
        }
        Ok(())
    }
}

impl Drop for NamedPipeConnection {
    fn drop(&mut self) {
        if self.server_side && self.handle != INVALID_HANDLE_VALUE {
            unsafe { DisconnectNamedPipe(self.handle) };
        }
        close_if_valid(&mut self.handle);
    }
}
