use super::*;

#[cfg(windows)]
pub(super) fn file_identity(handle: HANDLE) -> Result<WindowsFileIdentity, PathAuthorityError> {
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(handle, &mut information) } == 0 {
        return Err(PathAuthorityError::InvalidPath);
    }
    Ok(WindowsFileIdentity {
        volume_serial: information.dwVolumeSerialNumber,
        file_index: ((information.nFileIndexHigh as u64) << 32) | information.nFileIndexLow as u64,
    })
}

pub fn workspace_relative_path_valid(value: &str) -> bool {
    if value.is_empty()
        || value.contains(['\0', '\n', '\r', ':'])
        || value.starts_with('/')
        || value.starts_with('\\')
        || value.starts_with("//")
        || value.starts_with(r"\\?\")
        || value.starts_with("//?/")
        || value
            .as_bytes()
            .get(1)
            .is_some_and(|separator| *separator == b':')
        || Path::new(value).is_absolute()
    {
        return false;
    }
    !value
        .replace('\\', "/")
        .split('/')
        .any(|component| component == "..")
}

pub fn workspace_input_path_valid(value: &str) -> bool {
    workspace_relative_path_valid(value) || workspace_absolute_path_valid(value)
}

pub(super) fn workspace_absolute_path_valid(value: &str) -> bool {
    if value.is_empty()
        || value.contains(['\0', '\n', '\r'])
        || value.starts_with('\\')
        || value.starts_with('/')
        || value.starts_with("//")
        || value.starts_with(r"\\?\")
        || value.starts_with("//?/")
    {
        return false;
    }
    let path = Path::new(value);
    if !path.is_absolute()
        || is_verbatim_path(path)
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        let bytes = value.as_bytes();
        if bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || !matches!(bytes[2], b'\\' | b'/')
            || value[2..].contains(':')
        {
            return false;
        }
    }
    true
}

pub(super) fn administrator_absolute_path_valid(value: &str) -> bool {
    if value.is_empty()
        || value.contains(['\0', '\n', '\r'])
        || value.starts_with(r"\\?\")
        || value.starts_with("//?/")
    {
        return false;
    }
    let path = Path::new(value);
    path.is_absolute()
        && !is_verbatim_path(path)
        && !path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
}

#[cfg(windows)]
pub(super) fn lexical_path_starts_with(path: &Path, root: &Path) -> bool {
    let mut path_components = path.components();
    root.components().all(|root_component| {
        path_components.next().is_some_and(|path_component| {
            path_component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&root_component.as_os_str().to_string_lossy())
        })
    })
}

#[cfg(not(windows))]
pub(super) fn lexical_path_starts_with(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

#[cfg(windows)]
pub(crate) fn is_verbatim_path(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let prefix = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    path.as_os_str().encode_wide().take(prefix.len()).eq(prefix)
}

#[cfg(not(windows))]
pub(crate) fn is_verbatim_path(_path: &Path) -> bool {
    false
}

#[cfg(windows)]
pub(super) fn ordinary_path(path: &Path) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let wide = path.as_os_str().encode_wide().collect::<Vec<_>>();
    let verbatim = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    let verbatim_unc = [
        b'\\' as u16,
        b'\\' as u16,
        b'?' as u16,
        b'\\' as u16,
        b'U' as u16,
        b'N' as u16,
        b'C' as u16,
        b'\\' as u16,
    ];
    let ordinary = if wide.starts_with(&verbatim_unc) {
        let mut value = vec![b'\\' as u16, b'\\' as u16];
        value.extend_from_slice(&wide[verbatim_unc.len()..]);
        value
    } else if wide.starts_with(&verbatim) {
        wide[verbatim.len()..].to_vec()
    } else {
        wide
    };
    (!ordinary.is_empty()).then(|| PathBuf::from(OsString::from_wide(&ordinary)))
}

#[cfg(not(windows))]
pub(super) fn ordinary_path(path: &Path) -> Option<PathBuf> {
    Some(path.to_path_buf())
}

#[cfg(windows)]
pub(super) fn final_path_from_handle(handle: HANDLE) -> Result<PathBuf, PathAuthorityError> {
    let needed = unsafe { GetFinalPathNameByHandleW(handle, null_mut(), 0, 0) };
    if needed == 0 {
        return Err(PathAuthorityError::InvalidPath);
    }
    let mut buffer = vec![0u16; needed as usize + 1];
    let written =
        unsafe { GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, 0) };
    if written == 0 || written as usize >= buffer.len() {
        return Err(PathAuthorityError::InvalidPath);
    }
    let final_path = PathBuf::from(OsString::from_wide(&buffer[..written as usize]));
    ordinary_path(&final_path).ok_or(PathAuthorityError::InvalidPath)
}

#[cfg(not(windows))]
pub(super) fn final_opened_path(path: &Path) -> Result<PathBuf, PathAuthorityError> {
    std::fs::canonicalize(path).map_err(|_| PathAuthorityError::NotFound)
}
