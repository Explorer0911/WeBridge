use std::path::{Component, Path, PathBuf};

#[cfg(windows)]
use std::ffi::OsString;
#[cfg(windows)]
use std::fs::File;
#[cfg(windows)]
use std::os::windows::ffi::{OsStrExt, OsStringExt};
#[cfg(windows)]
use std::os::windows::io::{FromRawHandle, RawHandle};
#[cfg(windows)]
use std::ptr::{null, null_mut};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileAttributeTagInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, OPEN_EXISTING,
};

mod helpers;
pub use helpers::{workspace_input_path_valid, workspace_relative_path_valid};
pub(crate) use helpers::is_verbatim_path;
use helpers::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathAuthorityScope {
    ActiveWorkspace,
    BrokerAdministrator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathAuthorityError {
    InvalidPath,
    NotFound,
    OutsideAuthority,
}

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowsFileIdentity {
    volume_serial: u32,
    file_index: u64,
}

#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct WorkspaceLifetimePin {
    _file: File,
    identity: WindowsFileIdentity,
    execution_root: PathBuf,
}

#[cfg(windows)]
impl WorkspaceLifetimePin {
    pub(crate) fn validate_current(&self) -> Result<(), PathAuthorityError> {
        let current = WorkspaceResolver::active_workspace(&self.execution_root)?;
        let canonical_root = current
            .canonical_root
            .as_ref()
            .expect("active workspace authority has canonical root");
        let handle = current.open_validated_handle_with_share(
            canonical_root,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        )?;
        if file_identity(handle.raw_handle())? == self.identity {
            Ok(())
        } else {
            Err(PathAuthorityError::OutsideAuthority)
        }
    }
}

#[cfg(not(windows))]
#[derive(Debug)]
pub(crate) struct WorkspaceLifetimePin;

#[cfg(not(windows))]
impl WorkspaceLifetimePin {
    pub(crate) fn validate_current(&self) -> Result<(), PathAuthorityError> {
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceResolver {
    scope: PathAuthorityScope,
    execution_root: Option<PathBuf>,
    canonical_root: Option<PathBuf>,
    #[cfg(windows)]
    root_identity: Option<WindowsFileIdentity>,
}

#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct ValidatedPathHandle {
    handle: HANDLE,
    final_path: PathBuf,
}

#[cfg(windows)]
impl ValidatedPathHandle {
    pub(crate) const fn raw_handle(&self) -> HANDLE {
        self.handle
    }

    pub(crate) fn final_path(&self) -> &Path {
        &self.final_path
    }

    pub(crate) fn metadata(&self) -> std::io::Result<std::fs::Metadata> {
        let file =
            std::mem::ManuallyDrop::new(unsafe { File::from_raw_handle(self.handle as RawHandle) });
        file.metadata()
    }

    pub(crate) fn regular_file_link_count(&self) -> Result<Option<u32>, PathAuthorityError> {
        let mut information = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(self.handle, &mut information) } == 0 {
            return Err(PathAuthorityError::InvalidPath);
        }
        if information.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            Ok(None)
        } else {
            Ok(Some(information.nNumberOfLinks))
        }
    }

    pub(crate) fn into_file(self) -> File {
        let handle = self.handle;
        std::mem::forget(self);
        unsafe { File::from_raw_handle(handle as RawHandle) }
    }
}

#[cfg(windows)]
impl Drop for ValidatedPathHandle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

impl WorkspaceResolver {
    pub fn active_workspace(root: &Path) -> Result<Self, PathAuthorityError> {
        if !root.is_absolute() || is_verbatim_path(root) || !root.is_dir() {
            return Err(PathAuthorityError::InvalidPath);
        }
        let canonical_root = ordinary_path(
            &std::fs::canonicalize(root).map_err(|_| PathAuthorityError::InvalidPath)?,
        )
        .ok_or(PathAuthorityError::InvalidPath)?;
        let mut authority = Self {
            scope: PathAuthorityScope::ActiveWorkspace,
            execution_root: Some(root.to_path_buf()),
            canonical_root: Some(canonical_root),
            #[cfg(windows)]
            root_identity: None,
        };
        #[cfg(windows)]
        {
            let canonical_root = authority
                .canonical_root
                .as_ref()
                .expect("active workspace authority has canonical root");
            let handle = authority.open_validated_handle_with_share(
                canonical_root,
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            )?;
            authority.root_identity = Some(file_identity(handle.raw_handle())?);
        }
        Ok(authority)
    }

    pub fn broker_administrator() -> Self {
        Self {
            scope: PathAuthorityScope::BrokerAdministrator,
            execution_root: None,
            canonical_root: None,
            #[cfg(windows)]
            root_identity: None,
        }
    }

    pub(crate) fn workspace_identity_token(&self) -> Option<String> {
        #[cfg(windows)]
        {
            self.root_identity.map(|identity| {
                format!(
                    "win32-file-id:{:08x}:{:016x}",
                    identity.volume_serial, identity.file_index
                )
            })
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    pub(crate) fn matches_workspace_identity_token(
        &self,
        expected: &str,
    ) -> Result<(), PathAuthorityError> {
        self.validate_root_identity()?;
        self.workspace_identity_token()
            .filter(|current| current == expected)
            .map(|_| ())
            .ok_or(PathAuthorityError::OutsideAuthority)
    }

    pub(crate) fn pin_active_workspace_lifetime(
        root: &Path,
    ) -> Result<WorkspaceLifetimePin, PathAuthorityError> {
        #[cfg(windows)]
        {
            let authority = Self::active_workspace(root)?;
            let canonical_root = authority
                .canonical_root
                .as_ref()
                .expect("active workspace authority has canonical root");
            // Retain the original authorization-root object and its File-ID for
            // the facade lifetime. Windows may allow a directory rename even
            // while a handle is open, so this handle is identity evidence, not
            // a rename lock; callers must revalidate the current textual root.
            let handle = authority.open_validated_handle_with_share(
                canonical_root,
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            )?;
            let identity = file_identity(handle.raw_handle())?;
            Ok(WorkspaceLifetimePin {
                _file: handle.into_file(),
                identity,
                execution_root: root.to_path_buf(),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = root;
            Ok(WorkspaceLifetimePin)
        }
    }

    pub const fn scope(&self) -> PathAuthorityScope {
        self.scope
    }

    fn validate_root_identity(&self) -> Result<(), PathAuthorityError> {
        #[cfg(windows)]
        {
            if self.scope != PathAuthorityScope::ActiveWorkspace {
                return Ok(());
            }
            let Some(expected) = self.root_identity else {
                return Ok(());
            };
            let root = self
                .execution_root
                .as_ref()
                .expect("active workspace authority has execution root");
            let wide = root
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<_>>();
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(PathAuthorityError::OutsideAuthority);
            }
            let checked = (|| {
                let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
                let tagged = unsafe {
                    GetFileInformationByHandleEx(
                        handle,
                        FileAttributeTagInfo,
                        (&mut tag as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                        std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
                    )
                };
                if tagged == 0 || tag.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(PathAuthorityError::OutsideAuthority);
                }
                let final_path = final_path_from_handle(handle)?;
                if self.canonical_root.as_deref() != Some(final_path.as_path()) {
                    return Err(PathAuthorityError::OutsideAuthority);
                }
                if file_identity(handle)? != expected {
                    return Err(PathAuthorityError::OutsideAuthority);
                }
                Ok(())
            })();
            unsafe { CloseHandle(handle) };
            checked
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }

    pub fn input_path(&self, raw: &str) -> Result<PathBuf, PathAuthorityError> {
        self.validate_root_identity()?;
        match self.scope {
            PathAuthorityScope::ActiveWorkspace => {
                if !workspace_input_path_valid(raw) {
                    return Err(PathAuthorityError::InvalidPath);
                }
                let path = Path::new(raw);
                if path.is_absolute() {
                    Ok(path.to_path_buf())
                } else {
                    Ok(self
                        .execution_root
                        .as_ref()
                        .expect("active workspace authority has execution root")
                        .join(path))
                }
            }
            PathAuthorityScope::BrokerAdministrator => {
                if !administrator_absolute_path_valid(raw) {
                    return Err(PathAuthorityError::InvalidPath);
                }
                Ok(PathBuf::from(raw))
            }
        }
    }

    pub fn input_is_within_execution_root(&self, raw: &str) -> Result<bool, PathAuthorityError> {
        let candidate = self.input_path(raw)?;
        match self.scope {
            PathAuthorityScope::ActiveWorkspace => Ok(lexical_path_starts_with(
                &candidate,
                self.execution_root
                    .as_ref()
                    .expect("active workspace authority has execution root"),
            )),
            PathAuthorityScope::BrokerAdministrator => Ok(true),
        }
    }

    pub fn resolve_existing(&self, raw: &str) -> Result<PathBuf, PathAuthorityError> {
        let candidate = self.input_path(raw)?;
        if self.scope == PathAuthorityScope::ActiveWorkspace
            && !lexical_path_starts_with(
                &candidate,
                self.execution_root
                    .as_ref()
                    .expect("active workspace authority has execution root"),
            )
        {
            return Err(PathAuthorityError::OutsideAuthority);
        }
        let canonical = ordinary_path(
            &std::fs::canonicalize(candidate).map_err(|_| PathAuthorityError::NotFound)?,
        )
        .ok_or(PathAuthorityError::InvalidPath)?;
        self.validate_root_identity()?;
        self.allows_canonical(&canonical)
            .then_some(canonical)
            .ok_or(PathAuthorityError::OutsideAuthority)
    }

    /// Resolve the directory entry named by `raw` without following the final
    /// reparse point. Ancestors remain authority-validated, so mutation callers
    /// operate on the entry itself rather than accidentally on its referent.
    pub fn resolve_existing_entry(&self, raw: &str) -> Result<PathBuf, PathAuthorityError> {
        let candidate = self.input_path(raw)?;
        if self.scope == PathAuthorityScope::ActiveWorkspace
            && !lexical_path_starts_with(
                &candidate,
                self.execution_root
                    .as_ref()
                    .expect("active workspace authority has execution root"),
            )
        {
            return Err(PathAuthorityError::OutsideAuthority);
        }
        if std::fs::symlink_metadata(&candidate).is_err() {
            return Err(PathAuthorityError::NotFound);
        }
        let parent = candidate.parent().ok_or(PathAuthorityError::InvalidPath)?;
        let final_parent = self.revalidate_opened_path(parent)?;
        let name = candidate
            .file_name()
            .filter(|value| !value.is_empty())
            .ok_or(PathAuthorityError::InvalidPath)?;
        let entry = final_parent.join(name);
        self.validate_root_identity()?;
        self.allows_canonical(&entry)
            .then_some(entry)
            .ok_or(PathAuthorityError::OutsideAuthority)
    }

    pub fn resolve_missing_leaf(&self, raw: &str) -> Result<PathBuf, PathAuthorityError> {
        let candidate = self.input_path(raw)?;
        if self.scope == PathAuthorityScope::ActiveWorkspace
            && !lexical_path_starts_with(
                &candidate,
                self.execution_root
                    .as_ref()
                    .expect("active workspace authority has execution root"),
            )
        {
            return Err(PathAuthorityError::OutsideAuthority);
        }
        if std::fs::symlink_metadata(&candidate).is_ok() {
            return self.resolve_existing_entry(raw);
        }
        let parent = candidate.parent().ok_or(PathAuthorityError::InvalidPath)?;
        let final_parent = self.revalidate_opened_path(parent)?;
        self.validate_root_identity()?;
        if !final_parent.is_dir() {
            return Err(PathAuthorityError::InvalidPath);
        }
        let name = candidate
            .file_name()
            .filter(|value| !value.is_empty())
            .ok_or(PathAuthorityError::InvalidPath)?;
        let resolved = final_parent.join(name);
        self.allows_canonical(&resolved)
            .then_some(resolved)
            .ok_or(PathAuthorityError::OutsideAuthority)
    }

    pub fn resolve_workspace_path(
        &self,
        raw: Option<&str>,
        default_cwd: &str,
        allow_missing_leaf: bool,
    ) -> Result<PathBuf, PathAuthorityError> {
        if self.scope != PathAuthorityScope::ActiveWorkspace {
            return Err(PathAuthorityError::InvalidPath);
        }
        let default_cwd = if default_cwd.trim().is_empty() {
            "."
        } else {
            default_cwd
        };
        let selected = match raw.filter(|value| !value.trim().is_empty()) {
            Some(value) if Path::new(value).is_absolute() => PathBuf::from(value),
            Some(value) => Path::new(default_cwd).join(value),
            None => PathBuf::from(default_cwd),
        };
        let selected = selected.to_str().ok_or(PathAuthorityError::InvalidPath)?;
        if allow_missing_leaf {
            self.resolve_missing_leaf(selected)
        } else {
            self.resolve_existing(selected)
        }
    }

    pub fn revalidate_opened_path(&self, path: &Path) -> Result<PathBuf, PathAuthorityError> {
        #[cfg(windows)]
        {
            Ok(self
                .open_validated_handle(path, 0)?
                .final_path()
                .to_path_buf())
        }
        #[cfg(not(windows))]
        {
            let final_path = final_opened_path(path)?;
            self.allows_canonical(&final_path)
                .then_some(final_path)
                .ok_or(PathAuthorityError::OutsideAuthority)
        }
    }

    #[cfg(windows)]
    pub(crate) fn open_validated_handle(
        &self,
        path: &Path,
        desired_access: u32,
    ) -> Result<ValidatedPathHandle, PathAuthorityError> {
        self.open_validated_handle_with_share(
            path,
            desired_access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        )
    }

    #[cfg(windows)]
    pub(crate) fn open_exclusive_validated_handle(
        &self,
        path: &Path,
        desired_access: u32,
    ) -> Result<ValidatedPathHandle, PathAuthorityError> {
        self.open_validated_handle_with_share(path, desired_access, 0)
    }

    #[cfg(windows)]
    pub(crate) fn open_move_root_validated_handle(
        &self,
        path: &Path,
        desired_access: u32,
    ) -> Result<ValidatedPathHandle, PathAuthorityError> {
        self.open_validated_handle_with_share(path, desired_access, FILE_SHARE_READ)
    }

    #[cfg(windows)]
    pub(crate) fn open_entry_validated_handle(
        &self,
        path: &Path,
        desired_access: u32,
    ) -> Result<ValidatedPathHandle, PathAuthorityError> {
        self.open_validated_handle_with_share_mode(
            path,
            desired_access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            true,
        )
    }

    #[cfg(windows)]
    pub(crate) fn open_move_entry_validated_handle(
        &self,
        path: &Path,
        desired_access: u32,
    ) -> Result<ValidatedPathHandle, PathAuthorityError> {
        self.open_validated_handle_with_share_mode(path, desired_access, FILE_SHARE_READ, true)
    }

    #[cfg(windows)]
    pub(crate) fn open_write_locked_validated_handle(
        &self,
        path: &Path,
        desired_access: u32,
    ) -> Result<ValidatedPathHandle, PathAuthorityError> {
        self.open_validated_handle_with_share(
            path,
            desired_access,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
        )
    }

    #[cfg(windows)]
    fn open_validated_handle_with_share(
        &self,
        path: &Path,
        desired_access: u32,
        share_mode: u32,
    ) -> Result<ValidatedPathHandle, PathAuthorityError> {
        self.open_validated_handle_with_share_mode(path, desired_access, share_mode, false)
    }

    #[cfg(windows)]
    fn open_validated_handle_with_share_mode(
        &self,
        path: &Path,
        desired_access: u32,
        share_mode: u32,
        allow_terminal_reparse: bool,
    ) -> Result<ValidatedPathHandle, PathAuthorityError> {
        self.validate_root_identity()?;
        let wide = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                desired_access,
                share_mode,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(PathAuthorityError::NotFound);
        }
        let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
        let tagged = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileAttributeTagInfo,
                (&mut tag as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if tagged == 0
            || (!allow_terminal_reparse && tag.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        {
            unsafe { CloseHandle(handle) };
            return Err(if tagged == 0 {
                PathAuthorityError::InvalidPath
            } else {
                PathAuthorityError::OutsideAuthority
            });
        }
        if self.scope == PathAuthorityScope::ActiveWorkspace
            && tag.FileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            && tag.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
        {
            let mut information = BY_HANDLE_FILE_INFORMATION::default();
            if unsafe { GetFileInformationByHandle(handle, &mut information) } == 0 {
                unsafe { CloseHandle(handle) };
                return Err(PathAuthorityError::InvalidPath);
            }
            // GetFinalPathNameByHandleW reports only the opened alias. A regular
            // file with multiple NTFS names therefore cannot be proven to be
            // exclusively owned by the active-workspace object boundary.
            if information.nNumberOfLinks > 1 {
                unsafe { CloseHandle(handle) };
                return Err(PathAuthorityError::OutsideAuthority);
            }
        }
        let final_path = match final_path_from_handle(handle) {
            Ok(path) if self.allows_canonical(&path) => path,
            Ok(_) => {
                unsafe { CloseHandle(handle) };
                return Err(PathAuthorityError::OutsideAuthority);
            }
            Err(error) => {
                unsafe { CloseHandle(handle) };
                return Err(error);
            }
        };
        if let Err(error) = self.validate_root_identity() {
            unsafe { CloseHandle(handle) };
            return Err(error);
        }
        Ok(ValidatedPathHandle { handle, final_path })
    }

    pub fn revalidate_parent(&self, path: &Path) -> Result<PathBuf, PathAuthorityError> {
        let parent = path.parent().ok_or(PathAuthorityError::InvalidPath)?;
        let final_parent = self.revalidate_opened_path(parent)?;
        final_parent
            .is_dir()
            .then_some(final_parent)
            .ok_or(PathAuthorityError::InvalidPath)
    }

    pub fn allows_canonical(&self, canonical: &Path) -> bool {
        let Some(canonical) = ordinary_path(canonical) else {
            return false;
        };
        match self.scope {
            PathAuthorityScope::ActiveWorkspace => canonical.starts_with(
                self.canonical_root
                    .as_ref()
                    .expect("active workspace authority has canonical root"),
            ),
            PathAuthorityScope::BrokerAdministrator => canonical.is_absolute(),
        }
    }

    pub fn discovery_stops_at(&self, canonical: &Path) -> bool {
        match self.scope {
            PathAuthorityScope::ActiveWorkspace => {
                ordinary_path(canonical).is_some_and(|canonical| {
                    self.canonical_root.as_deref() == Some(canonical.as_path())
                })
            }
            PathAuthorityScope::BrokerAdministrator => false,
        }
    }

    pub fn display_path(&self, canonical: &Path) -> Result<String, PathAuthorityError> {
        let canonical = ordinary_path(canonical).ok_or(PathAuthorityError::InvalidPath)?;
        let display = match self.scope {
            PathAuthorityScope::ActiveWorkspace => canonical
                .strip_prefix(
                    self.canonical_root
                        .as_ref()
                        .expect("active workspace authority has canonical root"),
                )
                .map_err(|_| PathAuthorityError::OutsideAuthority)?
                .to_string_lossy()
                .replace('\\', "/"),
            PathAuthorityScope::BrokerAdministrator => {
                if !canonical.is_absolute() {
                    return Err(PathAuthorityError::InvalidPath);
                }
                canonical.to_string_lossy().replace('\\', "/")
            }
        };
        Ok(if display.is_empty() {
            ".".to_string()
        } else {
            display
        })
    }

    pub fn canonical_root(&self) -> Option<&Path> {
        self.canonical_root.as_deref()
    }
}

#[cfg(all(test, windows))]
mod tests;
