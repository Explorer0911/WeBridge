use super::*;

pub(super) fn validate_broker_executable_for_current_install(
    broker_executable: &Path,
) -> Result<PathBuf, UacLaunchError> {
    let current_executable =
        std::env::current_exe().map_err(|_| UacLaunchError::InvalidBrokerExecutable)?;
    #[cfg(debug_assertions)]
    {
        validate_broker_executable(broker_executable, &current_executable, None)
    }
    #[cfg(not(debug_assertions))]
    let protected_root = Some(protected_machine_install_root()?);
    #[cfg(not(debug_assertions))]
    let trusted_broker = validate_broker_executable(
        broker_executable,
        &current_executable,
        protected_root.as_deref(),
    )?;
    #[cfg(not(debug_assertions))]
    let current = current_executable
        .canonicalize()
        .map_err(|_| UacLaunchError::InvalidBrokerExecutable)?;
    #[cfg(not(debug_assertions))]
    let install_root = current
        .parent()
        .ok_or(UacLaunchError::InvalidBrokerExecutable)?;
    #[cfg(not(debug_assertions))]
    verify_broker_installation_not_mutable_by_unprivileged_principal(
        install_root,
        &trusted_broker,
        protected_root.as_deref(),
    )?;
    #[cfg(not(debug_assertions))]
    Ok(trusted_broker)
}

#[cfg(debug_assertions)]
pub(super) struct DevelopmentBrokerPin {
    _file: File,
}

#[cfg(debug_assertions)]
pub(super) fn pin_development_broker(path: &Path) -> Result<DevelopmentBrokerPin, UacLaunchError> {
    let expected = path
        .canonicalize()
        .map_err(|_| UacLaunchError::InvalidBrokerExecutable)?;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&expected)
        .map_err(|_| UacLaunchError::InvalidBrokerExecutable)?;
    let pinned_path = path
        .canonicalize()
        .map_err(|_| UacLaunchError::InvalidBrokerExecutable)?;
    if !same_windows_path(&expected, &pinned_path) {
        return Err(UacLaunchError::InvalidBrokerExecutable);
    }
    Ok(DevelopmentBrokerPin { _file: file })
}

pub(super) fn validate_broker_executable(
    broker_executable: &Path,
    current_executable: &Path,
    protected_root: Option<&Path>,
) -> Result<PathBuf, UacLaunchError> {
    let valid_name = broker_executable
        .file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("webridge-privileged-broker.exe")
                || value.eq_ignore_ascii_case("webridge-privileged-broker.exe")
        });
    if !broker_executable.is_absolute() || !current_executable.is_absolute() || !valid_name {
        return Err(UacLaunchError::InvalidBrokerExecutable);
    }
    let metadata = std::fs::symlink_metadata(broker_executable)
        .map_err(|_| UacLaunchError::InvalidBrokerExecutable)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(UacLaunchError::InvalidBrokerExecutable);
    }
    let current = current_executable
        .canonicalize()
        .map_err(|_| UacLaunchError::InvalidBrokerExecutable)?;
    let install_root = current
        .parent()
        .ok_or(UacLaunchError::InvalidBrokerExecutable)?
        .to_path_buf();
    let expected = [
        "webridge-privileged-broker.exe",
        "webridge-privileged-broker.exe",
    ]
    .iter()
    .find_map(|name| install_root.join(name).canonicalize().ok())
    .ok_or(UacLaunchError::InvalidBrokerExecutable)?;
    let requested = broker_executable
        .canonicalize()
        .map_err(|_| UacLaunchError::InvalidBrokerExecutable)?;
    if !same_windows_path(&requested, &expected)
        || !requested
            .parent()
            .is_some_and(|parent| same_windows_path(parent, &install_root))
    {
        return Err(UacLaunchError::InvalidBrokerExecutable);
    }
    if let Some(protected_root) = protected_root {
        let protected_root = protected_root
            .canonicalize()
            .map_err(|_| UacLaunchError::InvalidBrokerExecutable)?;
        if !windows_path_is_within(&install_root, &protected_root) {
            return Err(UacLaunchError::InvalidBrokerExecutable);
        }
    }
    Ok(requested)
}

#[cfg(not(debug_assertions))]
pub(super) fn protected_machine_install_root() -> Result<PathBuf, UacLaunchError> {
    let mut buffer = [0u16; 260];
    let result = unsafe {
        SHGetFolderPathW(
            null_mut(),
            CSIDL_PROGRAM_FILES as i32,
            null_mut(),
            SHGFP_TYPE_CURRENT as u32,
            buffer.as_mut_ptr(),
        )
    };
    if result < 0 {
        return Err(UacLaunchError::InvalidBrokerExecutable);
    }
    let length = buffer
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(buffer.len());
    if length == 0 {
        return Err(UacLaunchError::InvalidBrokerExecutable);
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length])))
}

pub(super) fn same_windows_path(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

pub(super) fn windows_path_is_within(path: &Path, root: &Path) -> bool {
    let normalize = |value: &Path| {
        value
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    let path = normalize(path);
    let root = normalize(root);
    path == root || path.strip_prefix(&(root + "\\")).is_some()
}

#[cfg(any(not(debug_assertions), test))]
pub(super) fn verify_broker_installation_not_mutable_by_unprivileged_principal(
    install_root: &Path,
    broker_executable: &Path,
    protected_root: Option<&Path>,
) -> Result<(), UacLaunchError> {
    validate_install_object_security(broker_executable)?;
    require_each_access_right_denied(
        broker_executable,
        &[
            FILE_WRITE_DATA,
            FILE_APPEND_DATA,
            DELETE_ACCESS,
            WRITE_DAC_ACCESS,
            WRITE_OWNER_ACCESS,
        ],
        FILE_ATTRIBUTE_NORMAL,
    )?;
    validate_install_directory_security(install_root)?;

    if let Some(protected_root) = protected_root {
        let protected_root = protected_root
            .canonicalize()
            .map_err(|_| UacLaunchError::InvalidBrokerExecutable)?;
        let mut ancestor = install_root.parent();
        let mut reached_protected_root = same_windows_path(install_root, &protected_root);
        while let Some(directory) = ancestor {
            if !windows_path_is_within(directory, &protected_root) {
                break;
            }
            validate_install_directory_security(directory)?;
            if same_windows_path(directory, &protected_root) {
                reached_protected_root = true;
                break;
            }
            ancestor = directory.parent();
        }
        if !reached_protected_root {
            return Err(UacLaunchError::InvalidBrokerExecutable);
        }
    }
    Ok(())
}

#[cfg(any(not(debug_assertions), test))]
pub(super) fn validate_install_directory_security(path: &Path) -> Result<(), UacLaunchError> {
    validate_install_object_security(path)?;
    require_each_access_right_denied(
        path,
        &[
            FILE_ADD_FILE,
            FILE_ADD_SUBDIRECTORY,
            FILE_DELETE_CHILD,
            DELETE_ACCESS,
            WRITE_DAC_ACCESS,
            WRITE_OWNER_ACCESS,
        ],
        FILE_FLAG_BACKUP_SEMANTICS,
    )
}

#[cfg(any(not(debug_assertions), test))]
pub(super) fn validate_install_object_security(path: &Path) -> Result<(), UacLaunchError> {
    let path_wide = wide_null(path.as_os_str());
    let mut owner = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor = null_mut();
    let status = unsafe {
        GetNamedSecurityInfoW(
            path_wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 || descriptor.is_null() || owner.is_null() || dacl.is_null() {
        if !descriptor.is_null() {
            unsafe { LocalFree(descriptor) };
        }
        return Err(UacLaunchError::InvalidBrokerExecutable);
    }

    let validation = (|| {
        let owner_sid = sid_to_string(owner)?;
        if !trusted_install_mutation_sid(&owner_sid) {
            return Err(UacLaunchError::InvalidBrokerExecutable);
        }
        let ace_count = unsafe { (*dacl).AceCount };
        for index in 0..ace_count {
            let mut ace = null_mut();
            if unsafe { GetAce(dacl, u32::from(index), &mut ace) } == 0 || ace.is_null() {
                return Err(UacLaunchError::InvalidBrokerExecutable);
            }
            let header = unsafe { &*ace.cast::<ACE_HEADER>() };
            if header.AceFlags & INHERIT_ONLY_ACE as u8 != 0 {
                continue;
            }
            match header.AceType {
                ACCESS_ALLOWED_ACE_KIND => {
                    let allowed = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
                    if allowed.Mask & INSTALL_MUTATION_MASK == 0 {
                        continue;
                    }
                    let sid = (&raw const allowed.SidStart).cast_mut().cast();
                    let sid = sid_to_string(sid)?;
                    if !trusted_install_mutation_sid(&sid) {
                        return Err(UacLaunchError::InvalidBrokerExecutable);
                    }
                }
                ACCESS_DENIED_ACE_KIND => {}
                _ => return Err(UacLaunchError::InvalidBrokerExecutable),
            }
        }
        Ok(())
    })();
    unsafe { LocalFree(descriptor) };
    validation
}

#[cfg(any(not(debug_assertions), test))]
pub(super) fn sid_to_string(sid: *mut c_void) -> Result<String, UacLaunchError> {
    let mut sid_text: *mut u16 = null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut sid_text) } == 0 || sid_text.is_null() {
        return Err(UacLaunchError::InvalidBrokerExecutable);
    }
    let text = unsafe { wide_ptr_to_string(sid_text) };
    unsafe { LocalFree(sid_text.cast()) };
    Ok(text)
}

#[cfg(any(not(debug_assertions), test))]
pub(super) fn trusted_install_mutation_sid(sid: &str) -> bool {
    TRUSTED_INSTALL_MUTATION_SIDS
        .iter()
        .any(|trusted| sid.eq_ignore_ascii_case(trusted))
}

#[cfg(any(not(debug_assertions), test))]
pub(super) fn require_each_access_right_denied(
    path: &Path,
    mutation_rights: &[u32],
    flags: u32,
) -> Result<(), UacLaunchError> {
    let path = wide_null(path.as_os_str());
    for desired_access in mutation_rights {
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                *desired_access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                flags,
                null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(handle) };
            return Err(UacLaunchError::InvalidBrokerExecutable);
        }
        if last_error_code() != ERROR_ACCESS_DENIED {
            return Err(UacLaunchError::InvalidBrokerExecutable);
        }
    }
    Ok(())
}

pub(super) fn build_uac_parameters(pipe_name: &str, generation: u64) -> Result<String, UacLaunchError> {
    if generation == 0 || !is_valid_broker_pipe_name(pipe_name) {
        return Err(UacLaunchError::InvalidLaunchContext);
    }
    Ok(format!("--pipe {pipe_name} --generation {generation}"))
}
