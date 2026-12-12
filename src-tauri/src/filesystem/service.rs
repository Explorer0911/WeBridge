#[cfg(test)]
use std::collections::BTreeMap;
use std::fs::{self, DirEntry, File, Metadata, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(test)]
use base64::Engine as _;
#[cfg(test)]
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use sha2::{Digest, Sha256};

#[cfg(windows)]
use crate::workspace::path_authority::ValidatedPathHandle;
use crate::workspace::path_authority::{PathAuthorityError, PathAuthorityScope, WorkspaceResolver};

#[cfg(windows)]
#[derive(Debug)]
struct ValidatedDirectoryChain {
    _handles: Vec<ValidatedPathHandle>,
    final_path: PathBuf,
}

#[cfg(windows)]
impl ValidatedDirectoryChain {
    fn final_path(&self) -> &Path {
        &self.final_path
    }
}

#[cfg(windows)]
#[cfg(test)]
pub(crate) struct WorkspacePathGuard {
    _parent_chain: ValidatedDirectoryChain,
    _target: Option<ValidatedPathHandle>,
}

#[cfg(test)]
pub(crate) const MAX_FILESYSTEM_READ_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_INTERNAL_FILE_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_FILESYSTEM_ENTRIES: usize = 100_000;
#[cfg(test)]
pub(crate) const MAX_FILESYSTEM_RESULTS: usize = 10_000;
pub(crate) const MAX_FILESYSTEM_DEPTH: u32 = 64;

static TEMP_GENERATION: AtomicU64 = AtomicU64::new(1);

mod helpers;
mod mutations;
#[cfg(test)]
mod search;
#[cfg(test)]
mod transfer;

use helpers::*;

#[derive(Debug, Clone, Default)]
pub(crate) struct FilesystemCancellation(Arc<AtomicBool>);

impl FilesystemCancellation {
    #[cfg(test)]
    pub(crate) fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilesystemError {
    InvalidArgument,
    NotFound,
    OutsideAuthority,
    AlreadyExists,
    FileChanged,
    LimitExceeded,
    Cancelled,
    Io,
    #[cfg(test)]
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FilesystemEntry {
    pub path: String,
    pub kind: &'static str,
    pub size: u64,
    pub modified_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FilesystemListResult {
    pub entries: Vec<FilesystemEntry>,
    pub scanned_entries: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FilesystemStatResult {
    pub path: String,
    pub kind: &'static str,
    pub size: u64,
    pub modified_ms: Option<u64>,
    pub calculated_size: bool,
    pub scanned_entries: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg(test)]
pub(crate) struct FilesystemReadResult {
    pub path: String,
    pub offset: u64,
    pub total_bytes: u64,
    pub returned_bytes: usize,
    pub eof: bool,
    pub encoding: &'static str,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FilesystemMutationResult {
    pub path: String,
    pub destination: Option<String>,
    pub bytes: u64,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg(test)]
pub(crate) struct FilesystemHashResult {
    pub path: String,
    pub algorithm: &'static str,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone)]
#[cfg(test)]
pub(crate) struct FilesystemSearchOptions {
    pub recursive: bool,
    pub max_depth: u32,
    pub max_entries: usize,
    pub max_results: usize,
    pub pattern: String,
    pub kind: Option<String>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub modified_after_ms: Option<u64>,
    pub modified_before_ms: Option<u64>,
    pub sort_by: String,
    pub sort_order: String,
}

#[derive(Debug, Clone)]
#[cfg(test)]
pub(crate) struct FilesystemContentSearchOptions {
    pub recursive: bool,
    pub max_depth: u32,
    pub max_entries: usize,
    pub max_results: usize,
    pub max_file_bytes: usize,
    pub pattern: String,
    pub case_sensitive: bool,
}

#[cfg(test)]
impl Default for FilesystemContentSearchOptions {
    fn default() -> Self {
        Self {
            recursive: false,
            max_depth: 16,
            max_entries: 10_000,
            max_results: 100,
            max_file_bytes: MAX_FILESYSTEM_READ_BYTES,
            pattern: String::new(),
            case_sensitive: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg(test)]
pub(crate) struct FilesystemContentMatch {
    pub path: String,
    pub line: usize,
    pub column: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg(test)]
pub(crate) struct FilesystemContentSearchResult {
    pub matches: Vec<FilesystemContentMatch>,
    pub scanned_entries: usize,
    pub scanned_files: usize,
    pub skipped_binary_files: usize,
    pub skipped_oversized_files: usize,
    pub truncated: bool,
}

#[cfg(test)]
impl Default for FilesystemSearchOptions {
    fn default() -> Self {
        Self {
            recursive: false,
            max_depth: 16,
            max_entries: 10_000,
            max_results: 1_000,
            pattern: "*".into(),
            kind: None,
            min_size: None,
            max_size: None,
            modified_after_ms: None,
            modified_before_ms: None,
            sort_by: "path".into(),
            sort_order: "asc".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct FilesystemService {
    authority: WorkspaceResolver,
    cancellation: FilesystemCancellation,
}

impl FilesystemService {
    #[cfg(test)]
    pub(crate) fn active_workspace(root: &Path) -> Result<Self, FilesystemError> {
        Self::from_authority(
            crate::workspace::WorkspaceResolver::active_workspace(root).map_err(map_path_error)?,
        )
    }

    pub(crate) fn from_authority(authority: WorkspaceResolver) -> Result<Self, FilesystemError> {
        if authority.scope() != PathAuthorityScope::ActiveWorkspace {
            return Err(FilesystemError::InvalidArgument);
        }
        authority.input_path(".").map_err(map_path_error)?;
        Ok(Self {
            authority,
            cancellation: FilesystemCancellation::default(),
        })
    }

    #[cfg(test)]
    pub(crate) fn broker_administrator() -> Self {
        Self {
            authority: WorkspaceResolver::broker_administrator(),
            cancellation: FilesystemCancellation::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_cancellation(mut self, cancellation: FilesystemCancellation) -> Self {
        self.cancellation = cancellation;
        self
    }

    fn check_cancelled(&self) -> Result<(), FilesystemError> {
        if self.cancellation.is_cancelled() {
            Err(FilesystemError::Cancelled)
        } else {
            Ok(())
        }
    }

    #[cfg(windows)]
    fn reject_broker_aliased_mutation_handle(
        &self,
        handle: &ValidatedPathHandle,
    ) -> Result<(), FilesystemError> {
        if self.authority.scope() == PathAuthorityScope::BrokerAdministrator {
            self.reject_broker_control_plane_final_path(handle.final_path())?;
            if handle
                .regular_file_link_count()
                .map_err(map_path_error)?
                .is_some_and(|links| links > 1)
            {
                return Err(FilesystemError::OutsideAuthority);
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    fn reject_broker_control_plane_final_path(&self, path: &Path) -> Result<(), FilesystemError> {
        if self.authority.scope() == PathAuthorityScope::BrokerAdministrator
            && final_path_targets_webridge_control_plane(path)
        {
            return Err(FilesystemError::OutsideAuthority);
        }
        Ok(())
    }

    #[cfg(windows)]
    fn reject_broker_aliased_existing_target(&self, target: &Path) -> Result<(), FilesystemError> {
        if self.authority.scope() != PathAuthorityScope::BrokerAdministrator {
            return Ok(());
        }
        match fs::symlink_metadata(target) {
            Ok(_) => {
                let handle = self
                    .authority
                    .open_validated_handle(target, 0)
                    .map_err(map_path_error)?;
                self.reject_broker_aliased_mutation_handle(&handle)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(FilesystemError::Io),
        }
    }

    #[cfg(windows)]
    #[cfg(test)]
    pub(crate) fn pin_workspace_path(
        &self,
        path: &str,
        allow_missing_leaf: bool,
        allow_target_delete: bool,
    ) -> Result<WorkspacePathGuard, FilesystemError> {
        if self.authority.scope() != PathAuthorityScope::ActiveWorkspace {
            return Err(FilesystemError::InvalidArgument);
        }
        let target = if allow_missing_leaf {
            self.authority
                .resolve_missing_leaf(path)
                .map_err(map_path_error)?
        } else {
            self.authority
                .resolve_existing(path)
                .map_err(map_path_error)?
        };
        let parent_chain = if target.is_dir() && !allow_missing_leaf {
            self.open_directory_chain(&target)?
        } else {
            self.open_mutation_parent(&target)?
        };
        let target_handle = if !allow_missing_leaf {
            Some(if allow_target_delete {
                self.authority
                    .open_write_locked_validated_handle(&target, 0)
                    .map_err(map_path_error)?
            } else {
                self.authority
                    .open_validated_handle(&target, 0)
                    .map_err(map_path_error)?
            })
        } else {
            None
        };
        Ok(WorkspacePathGuard {
            _parent_chain: parent_chain,
            _target: target_handle,
        })
    }

    #[cfg(windows)]
    fn open_mutation_parent(
        &self,
        target: &Path,
    ) -> Result<ValidatedDirectoryChain, FilesystemError> {
        let parent = target.parent().ok_or(FilesystemError::InvalidArgument)?;
        let chain = self.open_directory_chain(parent)?;
        self.reject_broker_control_plane_final_path(chain.final_path())?;
        Ok(chain)
    }

    #[cfg(windows)]
    fn open_directory_chain(
        &self,
        directory: &Path,
    ) -> Result<ValidatedDirectoryChain, FilesystemError> {
        use windows_sys::Win32::Storage::FileSystem::FILE_LIST_DIRECTORY;
        let final_directory = self
            .authority
            .revalidate_opened_path(directory)
            .map_err(map_path_error)?;
        let mut ancestors = final_directory
            .ancestors()
            .filter(|path| path.is_absolute())
            .map(Path::to_path_buf)
            .collect::<Vec<_>>();
        ancestors.reverse();
        let start = match self.authority.scope() {
            PathAuthorityScope::ActiveWorkspace => {
                let root = self
                    .authority
                    .canonical_root()
                    .ok_or(FilesystemError::OutsideAuthority)?;
                ancestors
                    .iter()
                    .position(|path| windows_path_eq(path, root))
                    .ok_or(FilesystemError::OutsideAuthority)?
            }
            PathAuthorityScope::BrokerAdministrator => 0,
        };
        let mut handles = Vec::with_capacity(ancestors.len().saturating_sub(start));
        for path in ancestors.into_iter().skip(start) {
            let handle = self
                .authority
                .open_validated_handle(&path, FILE_LIST_DIRECTORY)
                .map_err(map_path_error)?;
            if !handle.final_path().is_dir() {
                return Err(FilesystemError::InvalidArgument);
            }
            handles.push(handle);
        }
        let final_path = handles
            .last()
            .map(|handle| handle.final_path().to_path_buf())
            .ok_or(FilesystemError::OutsideAuthority)?;
        if !windows_path_eq(&final_path, &final_directory) {
            return Err(FilesystemError::OutsideAuthority);
        }
        Ok(ValidatedDirectoryChain {
            _handles: handles,
            final_path,
        })
    }

    pub(crate) fn list(
        &self,
        path: &str,
        recursive: bool,
        max_depth: u32,
        max_entries: usize,
    ) -> Result<FilesystemListResult, FilesystemError> {
        self.check_cancelled()?;
        validate_walk_bounds(max_depth, max_entries)?;
        let root = self
            .authority
            .resolve_existing(path)
            .map_err(map_path_error)?;
        if !root.is_dir()
            || metadata_is_reparse(&fs::symlink_metadata(&root).map_err(|_| FilesystemError::Io)?)
        {
            return Err(FilesystemError::InvalidArgument);
        }
        if recursive {
            self.walk(&root, max_depth, max_entries)
        } else {
            // A non-recursive listing intentionally stops at the root children;
            // contents below a returned directory are outside the requested
            // traversal and therefore are not truncation.
            self.walk_with_root_pin(&root, 1, max_entries, false, false)
        }
    }

    pub(crate) fn stat(
        &self,
        path: &str,
        calculate_size: bool,
        max_depth: u32,
        max_entries: usize,
    ) -> Result<FilesystemStatResult, FilesystemError> {
        self.check_cancelled()?;
        let target = self
            .authority
            .resolve_existing(path)
            .map_err(map_path_error)?;
        #[cfg(windows)]
        let target_handle = self
            .authority
            .open_validated_handle(&target, 0)
            .map_err(map_path_error)?;
        #[cfg(windows)]
        let stable_target = target_handle.final_path().to_path_buf();
        #[cfg(windows)]
        let metadata = target_handle.metadata().map_err(|_| FilesystemError::Io)?;
        #[cfg(not(windows))]
        let stable_target = target;
        #[cfg(not(windows))]
        let metadata = fs::symlink_metadata(&stable_target).map_err(|_| FilesystemError::Io)?;
        if metadata_is_reparse(&metadata) {
            return Err(FilesystemError::OutsideAuthority);
        }
        let mut size = metadata.len();
        let mut scanned_entries = 0usize;
        let mut truncated = false;
        if calculate_size && metadata.is_dir() {
            validate_walk_bounds(max_depth, max_entries)?;
            let walked = self.walk(&stable_target, max_depth, max_entries)?;
            size = walked
                .entries
                .iter()
                .filter(|entry| entry.kind == "file")
                .map(|entry| entry.size)
                .sum();
            scanned_entries = walked.scanned_entries;
            truncated = walked.truncated;
        }
        Ok(FilesystemStatResult {
            path: self.display_path(&stable_target)?,
            kind: metadata_kind(&metadata),
            size,
            modified_ms: modified_ms(&metadata),
            calculated_size: calculate_size && metadata.is_dir(),
            scanned_entries,
            truncated,
        })
    }

    #[cfg(test)]
    pub(crate) fn read(
        &self,
        path: &str,
        offset: u64,
        max_bytes: usize,
    ) -> Result<FilesystemReadResult, FilesystemError> {
        self.check_cancelled()?;
        if max_bytes == 0 || max_bytes > MAX_FILESYSTEM_READ_BYTES {
            return Err(FilesystemError::LimitExceeded);
        }
        let target = self
            .authority
            .resolve_existing(path)
            .map_err(map_path_error)?;
        #[cfg(windows)]
        let target_handle = {
            use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;
            self.authority
                .open_validated_handle(&target, FILE_GENERIC_READ)
                .map_err(map_path_error)?
        };
        #[cfg(windows)]
        let stable_target = target_handle.final_path().to_path_buf();
        #[cfg(windows)]
        let metadata = target_handle.metadata().map_err(|_| FilesystemError::Io)?;
        #[cfg(not(windows))]
        let stable_target = target;
        #[cfg(not(windows))]
        let metadata = fs::symlink_metadata(&stable_target).map_err(|_| FilesystemError::Io)?;
        if !metadata.is_file() || metadata_is_reparse(&metadata) {
            return Err(FilesystemError::InvalidArgument);
        }
        let total_bytes = metadata.len();
        if offset > total_bytes {
            return Err(FilesystemError::InvalidArgument);
        }
        #[cfg(windows)]
        let mut file = target_handle.into_file();
        #[cfg(not(windows))]
        let mut file = File::open(&stable_target).map_err(|_| FilesystemError::Io)?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| FilesystemError::Io)?;
        let remaining = total_bytes.saturating_sub(offset).min(max_bytes as u64) as usize;
        let mut bytes = vec![0u8; remaining];
        file.read_exact(&mut bytes)
            .map_err(|_| FilesystemError::Io)?;
        let (encoding, content) = match std::str::from_utf8(&bytes) {
            Ok(text) => ("utf8", text.to_string()),
            Err(_) => ("base64", STANDARD.encode(&bytes)),
        };
        Ok(FilesystemReadResult {
            path: self.display_path(&stable_target)?,
            offset,
            total_bytes,
            returned_bytes: bytes.len(),
            eof: offset.saturating_add(bytes.len() as u64) >= total_bytes,
            encoding,
            content,
        })
    }

    #[cfg(test)]
    pub(crate) fn read_all_bytes(&self, path: &str) -> Result<Vec<u8>, FilesystemError> {
        self.read_bytes_with_limit(path, Some(MAX_INTERNAL_FILE_BYTES), || {})
    }

    pub(crate) fn read_bytes_bounded(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, FilesystemError> {
        self.read_bytes_with_limit(path, Some(max_bytes), || {})
    }

    fn read_bytes_with_limit<F>(
        &self,
        path: &str,
        max_bytes: Option<usize>,
        before_read: F,
    ) -> Result<Vec<u8>, FilesystemError>
    where
        F: FnOnce(),
    {
        let target = self
            .authority
            .resolve_existing(path)
            .map_err(map_path_error)?;
        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;
            let _parent_guard = self
                .open_directory_chain(target.parent().ok_or(FilesystemError::OutsideAuthority)?)?;
            let target_handle = self
                .authority
                .open_validated_handle(&target, FILE_GENERIC_READ)
                .map_err(map_path_error)?;
            let metadata = target_handle.metadata().map_err(|_| FilesystemError::Io)?;
            if !metadata.is_file() || metadata_is_reparse(&metadata) {
                return Err(FilesystemError::InvalidArgument);
            }
            if max_bytes.is_some_and(|limit| metadata.len() > limit as u64) {
                return Err(FilesystemError::LimitExceeded);
            }
            before_read();
            let mut file = target_handle.into_file();
            read_open_file_bytes_with_limit(&mut file, max_bytes)
        }
        #[cfg(not(windows))]
        {
            self.authority
                .revalidate_parent(&target)
                .map_err(map_path_error)?;
            let mut file = File::open(&target).map_err(|_| FilesystemError::Io)?;
            before_read();
            read_open_file_bytes_with_limit(&mut file, max_bytes)
        }
    }

    #[cfg(all(test, windows))]
    pub(crate) fn read_all_bytes_with_test_hook<F>(
        &self,
        path: &str,
        before_read: F,
    ) -> Result<Vec<u8>, FilesystemError>
    where
        F: FnOnce(),
    {
        self.read_bytes_with_limit(path, Some(MAX_INTERNAL_FILE_BYTES), before_read)
    }

    #[cfg(all(test, windows))]
    pub(crate) fn read_bytes_bounded_with_test_hook<F>(
        &self,
        path: &str,
        max_bytes: usize,
        before_read: F,
    ) -> Result<Vec<u8>, FilesystemError>
    where
        F: FnOnce(),
    {
        self.read_bytes_with_limit(path, Some(max_bytes), before_read)
    }


    #[cfg(test)]
    pub(crate) fn hash(&self, path: &str) -> Result<FilesystemHashResult, FilesystemError> {
        self.check_cancelled()?;
        let target = self
            .authority
            .resolve_existing(path)
            .map_err(map_path_error)?;
        #[cfg(windows)]
        let target_handle = {
            use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;
            self.authority
                .open_validated_handle(&target, FILE_GENERIC_READ)
                .map_err(map_path_error)?
        };
        #[cfg(windows)]
        let stable_target = target_handle.final_path().to_path_buf();
        #[cfg(windows)]
        let metadata = target_handle.metadata().map_err(|_| FilesystemError::Io)?;
        #[cfg(not(windows))]
        let stable_target = target;
        #[cfg(not(windows))]
        let metadata = fs::symlink_metadata(&stable_target).map_err(|_| FilesystemError::Io)?;
        if !metadata.is_file() || metadata_is_reparse(&metadata) {
            return Err(FilesystemError::InvalidArgument);
        }
        #[cfg(windows)]
        let mut file = target_handle.into_file();
        Ok(FilesystemHashResult {
            path: self.display_path(&stable_target)?,
            algorithm: "sha256",
            #[cfg(windows)]
            sha256: sha256_open_file(&mut file, &self.cancellation)?,
            #[cfg(not(windows))]
            sha256: sha256_file(&stable_target, &self.cancellation)?,
            bytes: metadata.len(),
        })
    }

    pub(crate) fn create_directory(
        &self,
        path: &str,
    ) -> Result<FilesystemMutationResult, FilesystemError> {
        let target = self
            .authority
            .resolve_missing_leaf(path)
            .map_err(map_path_error)?;
        if target.exists() {
            return Err(FilesystemError::AlreadyExists);
        }
        #[cfg(windows)]
        let parent_handle = self.open_mutation_parent(&target)?;
        #[cfg(windows)]
        let stable_target = parent_handle
            .final_path()
            .join(target.file_name().ok_or(FilesystemError::InvalidArgument)?);
        #[cfg(not(windows))]
        let stable_target = {
            self.authority
                .revalidate_parent(&target)
                .map_err(map_path_error)?;
            target
        };
        fs::create_dir(&stable_target).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                FilesystemError::AlreadyExists
            } else {
                FilesystemError::Io
            }
        })?;
        let final_target = match self.authority.revalidate_opened_path(&stable_target) {
            Ok(value) => value,
            Err(error) => {
                let _ = fs::remove_dir(&stable_target);
                return Err(map_path_error(error));
            }
        };
        Ok(FilesystemMutationResult {
            path: self.display_path(&final_target)?,
            destination: None,
            bytes: 0,
            changed: true,
        })
    }

    #[cfg(test)]
    pub(crate) fn remove_empty_directory(
        &self,
        path: &str,
    ) -> Result<FilesystemMutationResult, FilesystemError> {
        let mut result = self.delete(path, false, 1, 1)?;
        result.bytes = 0;
        Ok(result)
    }

    fn walk(
        &self,
        root: &Path,
        max_depth: u32,
        max_entries: usize,
    ) -> Result<FilesystemListResult, FilesystemError> {
        self.walk_with_root_pin(root, max_depth, max_entries, false, true)
    }

    fn walk_with_root_pin(
        &self,
        root: &Path,
        max_depth: u32,
        max_entries: usize,
        root_already_pinned: bool,
        report_depth_overflow: bool,
    ) -> Result<FilesystemListResult, FilesystemError> {
        self.check_cancelled()?;
        let mut entries = Vec::new();
        let mut scanned_entries = 0usize;
        let mut truncated = false;
        #[cfg(windows)]
        {
            let root_guard = if root_already_pinned {
                None
            } else {
                Some(self.open_directory_chain(root)?)
            };
            let stable_root = root_guard
                .as_ref()
                .map(|guard| guard.final_path().to_path_buf())
                .unwrap_or_else(|| root.to_path_buf());
            self.walk_windows_directory(
                &stable_root,
                0,
                max_depth,
                max_entries,
                &mut entries,
                &mut scanned_entries,
                &mut truncated,
                report_depth_overflow,
            )?;
        }
        #[cfg(not(windows))]
        {
            let _ = root_already_pinned;
            let mut stack = vec![(root.to_path_buf(), 0u32)];
            while let Some((directory, depth)) = stack.pop() {
                self.check_cancelled()?;
                if depth >= max_depth {
                    if report_depth_overflow
                        && directory_has_entry_with_budget(
                            &directory,
                            &mut scanned_entries,
                            max_entries,
                            &self.cancellation,
                        )?
                    {
                        truncated = true;
                    }
                    continue;
                }
                let (children, overflow) = read_dir_bounded(
                    &directory,
                    &mut scanned_entries,
                    max_entries,
                    &self.cancellation,
                )?;
                for child in children {
                    self.check_cancelled()?;
                    let path = child.path();
                    let metadata = fs::symlink_metadata(&path).map_err(|_| FilesystemError::Io)?;
                    if metadata_is_reparse(&metadata) {
                        return Err(FilesystemError::OutsideAuthority);
                    }
                    let stable_path = self
                        .authority
                        .revalidate_opened_path(&path)
                        .map_err(map_path_error)?;
                    entries.push(FilesystemEntry {
                        path: self.display_path(&stable_path)?,
                        kind: metadata_kind(&metadata),
                        size: metadata.len(),
                        modified_ms: modified_ms(&metadata),
                    });
                    if metadata.is_dir() {
                        stack.push((stable_path, depth + 1));
                    }
                }
                if overflow {
                    truncated = true;
                }
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(FilesystemListResult {
            entries,
            scanned_entries,
            truncated,
        })
    }

    #[cfg(windows)]
    #[allow(clippy::too_many_arguments)]
    fn walk_windows_directory(
        &self,
        directory: &Path,
        depth: u32,
        max_depth: u32,
        max_entries: usize,
        entries: &mut Vec<FilesystemEntry>,
        scanned_entries: &mut usize,
        truncated: &mut bool,
        report_depth_overflow: bool,
    ) -> Result<(), FilesystemError> {
        self.check_cancelled()?;
        if depth >= max_depth {
            if report_depth_overflow
                && directory_has_entry_with_budget(
                    directory,
                    scanned_entries,
                    max_entries,
                    &self.cancellation,
                )?
            {
                *truncated = true;
            }
            return Ok(());
        }
        let (children, overflow) =
            read_dir_bounded(directory, scanned_entries, max_entries, &self.cancellation)?;
        for child in children {
            self.check_cancelled()?;
            let path = child.path();
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => {
                    *truncated = true;
                    continue;
                }
            };
            if metadata_is_reparse(&metadata) {
                *truncated = true;
                continue;
            }
            use windows_sys::Win32::Storage::FileSystem::FILE_LIST_DIRECTORY;
            let child_handle = match self.authority.open_validated_handle(
                &path,
                if metadata.is_dir() {
                    FILE_LIST_DIRECTORY
                } else {
                    0
                },
            ) {
                Ok(handle) => handle,
                Err(_) => {
                    // Volume roots commonly contain system-owned directories that
                    // cannot be opened by the current token. Omit only that child;
                    // never turn it into an entry that escaped Path Authority and
                    // never make the whole authorized root appear missing.
                    *truncated = true;
                    continue;
                }
            };
            let stable_path = child_handle.final_path().to_path_buf();
            let metadata = child_handle.metadata().map_err(|_| FilesystemError::Io)?;
            entries.push(FilesystemEntry {
                path: self.display_path(&stable_path)?,
                kind: metadata_kind(&metadata),
                size: metadata.len(),
                modified_ms: modified_ms(&metadata),
            });
            if metadata.is_dir() {
                match self.walk_windows_directory(
                    &stable_path,
                    depth + 1,
                    max_depth,
                    max_entries,
                    entries,
                    scanned_entries,
                    truncated,
                    report_depth_overflow,
                ) {
                    Ok(()) => {}
                    Err(FilesystemError::Cancelled) => return Err(FilesystemError::Cancelled),
                    Err(_) => *truncated = true,
                }
            }
        }
        if overflow {
            *truncated = true;
        }
        Ok(())
    }

    #[cfg(test)]
    fn copy_directory_tree(
        &self,
        source: &Path,
        destination: &Path,
        max_depth: u32,
        max_entries: usize,
    ) -> Result<u64, FilesystemError> {
        let walked =
            self.walk_with_root_pin(source, max_depth, max_entries, cfg!(windows), true)?;
        if walked.truncated {
            return Err(FilesystemError::LimitExceeded);
        }
        let source_display = self.display_path(source)?;
        let destination_display = self.display_path(destination)?;
        let mut bytes = 0u64;
        for entry in walked
            .entries
            .iter()
            .filter(|entry| entry.kind == "directory")
        {
            self.check_cancelled()?;
            let relative = relative_from_display(&source_display, &entry.path)?;
            let target = join_display(&destination_display, &relative);
            self.create_directory(&target)?;
        }
        for entry in walked.entries.iter().filter(|entry| entry.kind == "file") {
            self.check_cancelled()?;
            let relative = relative_from_display(&source_display, &entry.path)?;
            let source_file = join_display(&source_display, &relative);
            let destination_file = join_display(&destination_display, &relative);
            let source_path = self
                .authority
                .resolve_existing(&source_file)
                .map_err(map_path_error)?;
            let destination_path = self
                .authority
                .resolve_missing_leaf(&destination_file)
                .map_err(map_path_error)?;
            bytes = bytes.saturating_add(self.copy_file_atomic(
                &source_path,
                &destination_path,
                false,
            )?);
        }
        if walked.entries.iter().any(|entry| entry.kind == "reparse") {
            return Err(FilesystemError::OutsideAuthority);
        }
        Ok(bytes)
    }

    fn display_path(&self, path: &Path) -> Result<String, FilesystemError> {
        self.authority.display_path(path).map_err(map_path_error)
    }
}

#[cfg(test)]
mod tests;
