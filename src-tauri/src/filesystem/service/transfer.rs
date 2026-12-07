use super::*;

impl FilesystemService {
pub(crate) fn copy(
    &self,
    source: &str,
    destination: &str,
    recursive: bool,
    overwrite: bool,
    max_depth: u32,
    max_entries: usize,
) -> Result<FilesystemMutationResult, FilesystemError> {
    self.check_cancelled()?;
    validate_walk_bounds(max_depth, max_entries)?;
    let source_path = self
        .authority
        .resolve_existing(source)
        .map_err(map_path_error)?;
    let metadata = fs::symlink_metadata(&source_path).map_err(|_| FilesystemError::Io)?;
    if metadata_is_reparse(&metadata) {
        return Err(FilesystemError::OutsideAuthority);
    }
    let destination_path = self
        .authority
        .resolve_missing_leaf(destination)
        .map_err(map_path_error)?;
    if metadata.is_file() {
        let bytes = self.copy_file_atomic(&source_path, &destination_path, overwrite)?;
        let destination_final = self
            .authority
            .resolve_existing(destination)
            .map_err(map_path_error)?;
        return Ok(FilesystemMutationResult {
            path: self.display_path(&source_path)?,
            destination: Some(self.display_path(&destination_final)?),
            bytes,
            changed: true,
        });
    }
    if !metadata.is_dir() || !recursive || destination_path.exists() {
        return Err(if destination_path.exists() {
            FilesystemError::AlreadyExists
        } else {
            FilesystemError::InvalidArgument
        });
    }
    #[cfg(windows)]
    {
        let source_guard = self.open_directory_chain(&source_path)?;
        let stable_source = source_guard.final_path().to_path_buf();
        self.copy_directory_from_stable_root(
            &stable_source,
            destination,
            max_depth,
            max_entries,
        )
    }
    #[cfg(not(windows))]
    self.copy_directory_from_stable_root(&source_path, destination, max_depth, max_entries)
}

fn copy_directory_from_stable_root(
    &self,
    source_path: &Path,
    destination: &str,
    max_depth: u32,
    max_entries: usize,
) -> Result<FilesystemMutationResult, FilesystemError> {
    self.create_directory(destination)?;
    let destination_path = self
        .authority
        .resolve_existing(destination)
        .map_err(map_path_error)?;
    #[cfg(windows)]
    let destination_guard = self.open_directory_chain(&destination_path)?;
    #[cfg(windows)]
    let destination_final = destination_guard.final_path().to_path_buf();
    #[cfg(not(windows))]
    let destination_final = destination_path;

    let copied =
        self.copy_directory_tree(source_path, &destination_final, max_depth, max_entries);
    let verified = copied.and_then(|bytes| {
        if tree_manifest(source_path, max_depth, max_entries, &self.cancellation)?
            != tree_manifest(
                &destination_final,
                max_depth,
                max_entries,
                &self.cancellation,
            )?
        {
            return Err(FilesystemError::Io);
        }
        Ok(bytes)
    });
    #[cfg(windows)]
    drop(destination_guard);
    let bytes = match verified {
        Ok(bytes) => bytes,
        Err(error) => {
            let cleanup = FilesystemService {
                authority: self.authority.clone(),
                cancellation: FilesystemCancellation::default(),
            };
            let _ = cleanup.delete(destination, true, max_depth, max_entries);
            return Err(error);
        }
    };
    Ok(FilesystemMutationResult {
        path: self.display_path(source_path)?,
        destination: Some(self.display_path(&destination_final)?),
        bytes,
        changed: true,
    })
}

pub(super) fn copy_file_atomic(
    &self,
    source: &Path,
    target: &Path,
    overwrite: bool,
) -> Result<u64, FilesystemError> {
    #[cfg(windows)]
    let source_handle = {
        use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;
        self.authority
            .open_validated_handle(source, FILE_GENERIC_READ)
            .map_err(map_path_error)?
    };
    #[cfg(windows)]
    let source = source_handle.final_path().to_path_buf();
    #[cfg(not(windows))]
    let source = self
        .authority
        .revalidate_opened_path(source)
        .map_err(map_path_error)?;
    let source_metadata = fs::symlink_metadata(&source).map_err(|_| FilesystemError::Io)?;
    if !source_metadata.is_file() || metadata_is_reparse(&source_metadata) {
        return Err(FilesystemError::InvalidArgument);
    }
    if let Ok(metadata) = fs::symlink_metadata(target) {
        if metadata_is_reparse(&metadata) || !metadata.is_file() {
            return Err(FilesystemError::OutsideAuthority);
        }
        if !overwrite {
            return Err(FilesystemError::AlreadyExists);
        }
    }
    #[cfg(windows)]
    let parent_handle = self.open_mutation_parent(target)?;
    #[cfg(windows)]
    let parent = parent_handle.final_path().to_path_buf();
    #[cfg(not(windows))]
    let parent = self
        .authority
        .revalidate_parent(target)
        .map_err(map_path_error)?;
    let leaf = target
        .file_name()
        .ok_or(FilesystemError::InvalidArgument)?
        .to_os_string();
    let temp = sibling_temp_path(&parent, target)?;
    let result = (|| {
        #[cfg(windows)]
        let mut input = source_handle.into_file();
        #[cfg(not(windows))]
        let mut input = File::open(&source).map_err(|_| FilesystemError::Io)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        let mut output = options.open(&temp).map_err(|_| FilesystemError::Io)?;
        let bytes = copy_with_cancellation(&mut input, &mut output, &self.cancellation)?;
        output.sync_all().map_err(|_| FilesystemError::Io)?;
        drop(output);
        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_GENERIC_READ};
            let temp_handle = self
                .authority
                .open_validated_handle(&temp, DELETE | FILE_GENERIC_READ)
                .map_err(map_path_error)?;
            let committed_path = parent_handle.final_path().join(&leaf);
            self.reject_broker_aliased_existing_target(&committed_path)?;
            rename_handle_to_path(temp_handle.raw_handle(), &committed_path, overwrite)
                .map_err(map_rename_error)?;
            let source_hash = sha256_open_file(&mut input, &self.cancellation)?;
            let mut committed = temp_handle.into_file();
            let destination_hash = sha256_open_file(&mut committed, &self.cancellation)?;
            if source_hash != destination_hash {
                let _ = delete_raw_handle(file_raw_handle(&committed));
                return Err(FilesystemError::Io);
            }
            Ok(bytes)
        }
        #[cfg(not(windows))]
        {
            atomic_replace(&temp, target, overwrite)?;
            Ok(bytes)
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(windows)]
fn copy_open_file_atomic(
    &self,
    input: &mut File,
    target: &Path,
    overwrite: bool,
) -> Result<u64, FilesystemError> {
    if let Ok(metadata) = fs::symlink_metadata(target) {
        if metadata_is_reparse(&metadata) || !metadata.is_file() {
            return Err(FilesystemError::OutsideAuthority);
        }
        if !overwrite {
            return Err(FilesystemError::AlreadyExists);
        }
    }
    let parent_handle = self.open_mutation_parent(target)?;
    let parent = parent_handle.final_path().to_path_buf();
    let leaf = target
        .file_name()
        .ok_or(FilesystemError::InvalidArgument)?
        .to_os_string();
    let temp = sibling_temp_path(&parent, target)?;
    let result = (|| {
        input
            .seek(SeekFrom::Start(0))
            .map_err(|_| FilesystemError::Io)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
        let mut output = options.open(&temp).map_err(|_| FilesystemError::Io)?;
        let bytes = copy_with_cancellation(input, &mut output, &self.cancellation)?;
        output.sync_all().map_err(|_| FilesystemError::Io)?;
        drop(output);

        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_GENERIC_READ};
        let temp_handle = self
            .authority
            .open_validated_handle(&temp, DELETE | FILE_GENERIC_READ)
            .map_err(map_path_error)?;
        let committed_path = parent_handle.final_path().join(&leaf);
        self.reject_broker_aliased_existing_target(&committed_path)?;
        rename_handle_to_path(temp_handle.raw_handle(), &committed_path, overwrite)
            .map_err(map_rename_error)?;
        let source_hash = sha256_open_file(input, &self.cancellation)?;
        let mut committed = temp_handle.into_file();
        let destination_hash = sha256_open_file(&mut committed, &self.cancellation)?;
        if source_hash != destination_hash {
            let _ = delete_raw_handle(file_raw_handle(&committed));
            return Err(FilesystemError::Io);
        }
        Ok(bytes)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(crate) fn move_path(
    &self,
    source: &str,
    destination: &str,
    recursive: bool,
    overwrite: bool,
    max_depth: u32,
    max_entries: usize,
) -> Result<FilesystemMutationResult, FilesystemError> {
    self.check_cancelled()?;
    validate_walk_bounds(max_depth, max_entries)?;
    let source_path = self
        .authority
        .resolve_existing_entry(source)
        .map_err(map_path_error)?;
    let source_display = self.display_path(&source_path)?;
    let initial_metadata =
        fs::symlink_metadata(&source_path).map_err(|_| FilesystemError::Io)?;
    let initial_is_reparse = metadata_is_reparse(&initial_metadata);
    let destination_path = self
        .authority
        .resolve_missing_leaf(destination)
        .map_err(map_path_error)?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_GENERIC_READ, FILE_LIST_DIRECTORY,
        };
        let _source_parent_guard = self.open_directory_chain(
            source_path
                .parent()
                .ok_or(FilesystemError::OutsideAuthority)?,
        )?;
        let desired_access = DELETE
            | if initial_is_reparse {
                0
            } else if initial_metadata.is_file() {
                FILE_GENERIC_READ
            } else if initial_metadata.is_dir() {
                FILE_LIST_DIRECTORY
            } else {
                return Err(FilesystemError::Unsupported);
            };
        let source_handle = self
            .authority
            .open_move_entry_validated_handle(&source_path, desired_access)
            .map_err(map_path_error)?;
        self.reject_broker_aliased_mutation_handle(&source_handle)?;
        let stable_source = source_handle.final_path().to_path_buf();
        let source_metadata =
            fs::symlink_metadata(&stable_source).map_err(|_| FilesystemError::Io)?;
        let source_is_reparse = metadata_is_reparse(&source_metadata);
        if source_metadata.is_dir() && !source_is_reparse && !recursive {
            return Err(FilesystemError::InvalidArgument);
        }
        if destination_path.exists() && !overwrite {
            return Err(FilesystemError::AlreadyExists);
        }
        if source_metadata.is_dir() && !source_is_reparse && destination_path.exists() {
            return Err(FilesystemError::AlreadyExists);
        }
        let parent_handle = self.open_mutation_parent(&destination_path)?;
        let destination_parent = parent_handle.final_path().to_path_buf();
        let destination_leaf = destination_path
            .file_name()
            .ok_or(FilesystemError::InvalidArgument)?
            .to_os_string();
        let committed_path = destination_parent.join(&destination_leaf);
        match rename_handle_to_path(source_handle.raw_handle(), &committed_path, overwrite) {
            Ok(()) => {
                let bytes = if source_metadata.is_file() {
                    source_metadata.len()
                } else {
                    0
                };
                drop(source_handle);
                let final_destination = self
                    .authority
                    .resolve_existing_entry(destination)
                    .map_err(map_path_error)?;
                return Ok(FilesystemMutationResult {
                    path: source_display,
                    destination: Some(self.display_path(&final_destination)?),
                    bytes,
                    changed: true,
                });
            }
            Err(error) if is_cross_volume(&error) => {}
            Err(error) => return Err(map_rename_error(error)),
        }
        drop(parent_handle);

        if source_is_reparse {
            return Err(FilesystemError::Unsupported);
        }

        if source_metadata.is_file() {
            let mut source_file = source_handle.into_file();
            let bytes =
                self.copy_open_file_atomic(&mut source_file, &destination_path, overwrite)?;
            delete_raw_handle(file_raw_handle(&source_file))
                .map_err(|_| FilesystemError::Io)?;
            let destination_final = self
                .authority
                .resolve_existing(destination)
                .map_err(map_path_error)?;
            return Ok(FilesystemMutationResult {
                path: source_display,
                destination: Some(self.display_path(&destination_final)?),
                bytes,
                changed: true,
            });
        }

        let mut locked_scanned = 0usize;
        let source_tree_locks = self.lock_cross_volume_move_tree(
            &stable_source,
            0,
            max_depth,
            max_entries,
            &mut locked_scanned,
        )?;
        let copied = self.copy_directory_from_stable_root(
            &stable_source,
            destination,
            max_depth,
            max_entries,
        )?;
        let source_manifest =
            tree_manifest(&stable_source, max_depth, max_entries, &self.cancellation)?;
        let destination_final = self
            .authority
            .resolve_existing(destination)
            .map_err(map_path_error)?;
        let destination_manifest = tree_manifest(
            &destination_final,
            max_depth,
            max_entries,
            &self.cancellation,
        )?;
        if source_manifest != destination_manifest {
            return Err(FilesystemError::FileChanged);
        }
        let mut expected_remaining = source_manifest
            .into_iter()
            .map(|entry| (entry.0.clone(), entry))
            .collect::<BTreeMap<_, _>>();
        let mut scanned = 0usize;
        let mut pending_delete = Vec::new();
        self.preflight_directory_delete_exact(
            &stable_source,
            Path::new(""),
            0,
            max_depth,
            &mut scanned,
            max_entries,
            &mut expected_remaining,
            &mut pending_delete,
        )?;
        if !expected_remaining.is_empty() {
            return Err(FilesystemError::FileChanged);
        }
        // Every child is now bound by a validated DELETE handle whose share
        // mode also blocks writers. The earlier read locks can be released
        // without reopening any pathname or creating a write window.
        drop(source_tree_locks);
        for handle in pending_delete {
            delete_raw_handle(handle.raw_handle()).map_err(|_| FilesystemError::Io)?;
        }
        delete_raw_handle(source_handle.raw_handle()).map_err(|_| FilesystemError::Io)?;
        Ok(copied)
    }
    #[cfg(not(windows))]
    {
        let source_metadata = initial_metadata;
        if source_metadata.is_dir() && !recursive {
            return Err(FilesystemError::InvalidArgument);
        }
        if destination_path.exists() && !overwrite {
            return Err(FilesystemError::AlreadyExists);
        }
        if source_metadata.is_dir() && destination_path.exists() {
            return Err(FilesystemError::AlreadyExists);
        }
        self.authority
            .revalidate_opened_path(&source_path)
            .map_err(map_path_error)?;
        self.authority
            .revalidate_parent(&destination_path)
            .map_err(map_path_error)?;
        match rename_path(&source_path, &destination_path, overwrite) {
            Ok(()) => {
                let final_destination = self
                    .authority
                    .revalidate_opened_path(&destination_path)
                    .map_err(map_path_error)?;
                return Ok(FilesystemMutationResult {
                    path: source_display,
                    destination: Some(self.display_path(&final_destination)?),
                    bytes: if source_metadata.is_file() {
                        source_metadata.len()
                    } else {
                        0
                    },
                    changed: true,
                });
            }
            Err(error) if is_cross_volume(&error) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(FilesystemError::AlreadyExists);
            }
            Err(_) => return Err(FilesystemError::Io),
        }
        let copied = self.copy(
            source,
            destination,
            recursive,
            overwrite,
            max_depth,
            max_entries,
        )?;
        self.delete(source, recursive, max_depth, max_entries)?;
        Ok(copied)
    }
}

pub(crate) fn delete(
    &self,
    path: &str,
    recursive: bool,
    max_depth: u32,
    max_entries: usize,
) -> Result<FilesystemMutationResult, FilesystemError> {
    self.check_cancelled()?;
    validate_walk_bounds(max_depth, max_entries)?;
    let target = self
        .authority
        .resolve_existing_entry(path)
        .map_err(map_path_error)?;
    let display_path = self.display_path(&target)?;
    if self.authority.scope() == PathAuthorityScope::ActiveWorkspace
        && self.authority.canonical_root() == Some(target.as_path())
    {
        return Err(FilesystemError::OutsideAuthority);
    }
    let metadata = fs::symlink_metadata(&target).map_err(|_| FilesystemError::Io)?;
    let target_is_reparse = metadata_is_reparse(&metadata);
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_LIST_DIRECTORY};
        let _parent_guard = self
            .open_directory_chain(target.parent().ok_or(FilesystemError::OutsideAuthority)?)?;
        let desired_access = DELETE
            | if target_is_reparse {
                0
            } else if metadata.is_dir() {
                FILE_LIST_DIRECTORY
            } else if metadata.is_file() {
                0
            } else {
                return Err(FilesystemError::Unsupported);
            };
        let target_handle = self
            .authority
            .open_entry_validated_handle(&target, desired_access)
            .map_err(map_path_error)?;
        self.reject_broker_aliased_mutation_handle(&target_handle)?;
        let stable_target = target_handle.final_path().to_path_buf();
        let stable_metadata =
            fs::symlink_metadata(&stable_target).map_err(|_| FilesystemError::Io)?;
        let stable_is_reparse = metadata_is_reparse(&stable_metadata);
        if stable_metadata.is_dir() && !stable_is_reparse {
            if recursive {
                let mut scanned = 0usize;
                self.delete_directory_contents_secure(
                    &stable_target,
                    0,
                    max_depth,
                    &mut scanned,
                    max_entries,
                )?;
            } else if fs::read_dir(&stable_target)
                .map_err(|_| FilesystemError::Io)?
                .next()
                .is_some()
            {
                return Err(FilesystemError::InvalidArgument);
            }
        } else if !stable_is_reparse && !stable_metadata.is_file() {
            return Err(FilesystemError::Unsupported);
        }
        delete_raw_handle(target_handle.raw_handle()).map_err(|error| {
            if error.kind() == std::io::ErrorKind::DirectoryNotEmpty {
                FilesystemError::InvalidArgument
            } else {
                FilesystemError::Io
            }
        })?;
    }
    #[cfg(not(windows))]
    {
        self.authority
            .revalidate_opened_path(&target)
            .map_err(map_path_error)?;
        self.authority
            .revalidate_parent(&target)
            .map_err(map_path_error)?;
        if metadata.is_dir() {
            if recursive {
                let walked = self.walk(&target, max_depth, max_entries)?;
                if walked.truncated {
                    return Err(FilesystemError::LimitExceeded);
                }
                fs::remove_dir_all(&target).map_err(|_| FilesystemError::Io)?;
            } else {
                fs::remove_dir(&target).map_err(|error| {
                    if error.kind() == std::io::ErrorKind::DirectoryNotEmpty {
                        FilesystemError::InvalidArgument
                    } else {
                        FilesystemError::Io
                    }
                })?;
            }
        } else if metadata.is_file() {
            fs::remove_file(&target).map_err(|_| FilesystemError::Io)?;
        } else {
            return Err(FilesystemError::Unsupported);
        }
    }
    Ok(FilesystemMutationResult {
        path: display_path,
        destination: None,
        bytes: metadata.len(),
        changed: true,
    })
}

#[cfg(windows)]
pub(super) fn lock_cross_volume_move_tree(
    &self,
    directory: &Path,
    depth: u32,
    max_depth: u32,
    max_entries: usize,
    scanned: &mut usize,
) -> Result<Vec<ValidatedPathHandle>, FilesystemError> {
    self.check_cancelled()?;
    if depth >= max_depth {
        return if directory_has_entry_with_budget(
            directory,
            scanned,
            max_entries,
            &self.cancellation,
        )? {
            Err(FilesystemError::LimitExceeded)
        } else {
            Ok(Vec::new())
        };
    }
    let (children, overflow) =
        read_dir_bounded(directory, scanned, max_entries, &self.cancellation)?;
    if overflow {
        return Err(FilesystemError::LimitExceeded);
    }
    let mut locks = Vec::new();
    for child in children {
        self.check_cancelled()?;
        let path = child.path();
        let metadata = fs::symlink_metadata(&path).map_err(|_| FilesystemError::Io)?;
        if metadata_is_reparse(&metadata) {
            return Err(FilesystemError::OutsideAuthority);
        }
        use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_READ, FILE_LIST_DIRECTORY};
        let handle = self
            .authority
            .open_write_locked_validated_handle(
                &path,
                if metadata.is_dir() {
                    FILE_LIST_DIRECTORY
                } else if metadata.is_file() {
                    FILE_GENERIC_READ
                } else {
                    return Err(FilesystemError::Unsupported);
                },
            )
            .map_err(map_path_error)?;
        self.reject_broker_aliased_mutation_handle(&handle)?;
        let stable = handle.final_path().to_path_buf();
        if metadata.is_dir() {
            let mut descendants = self.lock_cross_volume_move_tree(
                &stable,
                depth + 1,
                max_depth,
                max_entries,
                scanned,
            )?;
            locks.append(&mut descendants);
        }
        locks.push(handle);
    }
    Ok(locks)
}

#[cfg(windows)]
fn delete_directory_contents_secure(
    &self,
    directory: &Path,
    depth: u32,
    max_depth: u32,
    scanned: &mut usize,
    max_entries: usize,
) -> Result<(), FilesystemError> {
    let mut pending = Vec::new();
    self.preflight_directory_delete(
        directory,
        depth,
        max_depth,
        scanned,
        max_entries,
        &mut pending,
    )?;
    for handle in pending {
        delete_raw_handle(handle.raw_handle()).map_err(|_| FilesystemError::Io)?;
    }
    Ok(())
}

#[cfg(windows)]
fn preflight_directory_delete(
    &self,
    directory: &Path,
    depth: u32,
    max_depth: u32,
    scanned: &mut usize,
    max_entries: usize,
    pending: &mut Vec<ValidatedPathHandle>,
) -> Result<(), FilesystemError> {
    self.check_cancelled()?;
    // The caller owns a validated root handle, and each recursive call is
    // made while its validated child-directory handle remains alive. Those
    // handles omit FILE_SHARE_DELETE, so the enumerated directory object
    // cannot be replaced while this preflight walks it.
    if depth >= max_depth {
        return if directory_has_entry_with_budget(
            directory,
            scanned,
            max_entries,
            &self.cancellation,
        )? {
            Err(FilesystemError::LimitExceeded)
        } else {
            Ok(())
        };
    }
    let (children, overflow) =
        read_dir_bounded(directory, scanned, max_entries, &self.cancellation)?;
    if overflow {
        return Err(FilesystemError::LimitExceeded);
    }
    for child in children {
        self.check_cancelled()?;
        let path = child.path();
        let metadata = fs::symlink_metadata(&path).map_err(|_| FilesystemError::Io)?;
        let is_reparse = metadata_is_reparse(&metadata);
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_LIST_DIRECTORY};
        let access = DELETE
            | if is_reparse {
                0
            } else if metadata.is_dir() {
                FILE_LIST_DIRECTORY
            } else if metadata.is_file() {
                0
            } else {
                return Err(FilesystemError::Unsupported);
            };
        let handle = self
            .authority
            .open_move_entry_validated_handle(&path, access)
            .map_err(map_path_error)?;
        self.reject_broker_aliased_mutation_handle(&handle)?;
        let stable = handle.final_path().to_path_buf();
        let stable_metadata = fs::symlink_metadata(&stable).map_err(|_| FilesystemError::Io)?;
        let stable_is_reparse = metadata_is_reparse(&stable_metadata);
        if stable_metadata.is_dir() && !stable_is_reparse {
            self.preflight_directory_delete(
                &stable,
                depth + 1,
                max_depth,
                scanned,
                max_entries,
                pending,
            )?;
        } else if !stable_is_reparse && !stable_metadata.is_file() {
            return Err(FilesystemError::Unsupported);
        }
        pending.push(handle);
    }
    Ok(())
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub(super) fn preflight_directory_delete_exact(
    &self,
    directory: &Path,
    relative_directory: &Path,
    depth: u32,
    max_depth: u32,
    scanned: &mut usize,
    max_entries: usize,
    expected_remaining: &mut BTreeMap<String, TreeManifestEntry>,
    pending: &mut Vec<ValidatedPathHandle>,
) -> Result<(), FilesystemError> {
    self.check_cancelled()?;
    if depth >= max_depth {
        return if directory_has_entry_with_budget(
            directory,
            scanned,
            max_entries,
            &self.cancellation,
        )? {
            Err(FilesystemError::LimitExceeded)
        } else {
            Ok(())
        };
    }
    let (children, overflow) =
        read_dir_bounded(directory, scanned, max_entries, &self.cancellation)?;
    if overflow {
        return Err(FilesystemError::LimitExceeded);
    }
    for child in children {
        self.check_cancelled()?;
        let path = child.path();
        let metadata = fs::symlink_metadata(&path).map_err(|_| FilesystemError::Io)?;
        if metadata_is_reparse(&metadata) {
            return Err(FilesystemError::OutsideAuthority);
        }
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_GENERIC_READ, FILE_LIST_DIRECTORY,
        };
        let access = DELETE
            | if metadata.is_dir() {
                FILE_LIST_DIRECTORY
            } else if metadata.is_file() {
                FILE_GENERIC_READ
            } else {
                return Err(FilesystemError::Unsupported);
            };
        let handle = self
            .authority
            .open_move_root_validated_handle(&path, access)
            .map_err(map_path_error)?;
        self.reject_broker_aliased_mutation_handle(&handle)?;
        let stable = handle.final_path().to_path_buf();
        let stable_metadata = handle.metadata().map_err(|_| FilesystemError::Io)?;
        if metadata_is_reparse(&stable_metadata) {
            return Err(FilesystemError::OutsideAuthority);
        }
        // Manifest identity comes from the already-pinned traversal position,
        // not from the textual spelling returned by GetFinalPathNameByHandleW.
        // The latter may legitimately change case or use an 8.3 ancestor alias
        // (for example RUNNER~1 on hosted Windows runners) for the same object.
        let relative_path = relative_directory.join(child.file_name());
        let relative = relative_path.to_string_lossy().replace('\\', "/");
        let expected = expected_remaining
            .remove(&relative)
            .ok_or(FilesystemError::FileChanged)?;
        if stable_metadata.is_dir() {
            if expected.1 != "directory" || expected.2 != 0 || expected.3.is_some() {
                return Err(FilesystemError::FileChanged);
            }
            self.preflight_directory_delete_exact(
                &stable,
                &relative_path,
                depth + 1,
                max_depth,
                scanned,
                max_entries,
                expected_remaining,
                pending,
            )?;
        } else if stable_metadata.is_file() {
            let hash = sha256_file(&stable, &self.cancellation)?;
            if expected.1 != "file"
                || expected.2 != stable_metadata.len()
                || expected.3.as_deref() != Some(hash.as_str())
            {
                return Err(FilesystemError::FileChanged);
            }
        } else {
            return Err(FilesystemError::Unsupported);
        }
        pending.push(handle);
    }
    Ok(())
}
}
