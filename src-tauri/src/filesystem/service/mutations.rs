use super::*;

impl FilesystemService {
pub(crate) fn validate_new_file_path(&self, path: &str) -> Result<(), FilesystemError> {
    let target = self
        .authority
        .resolve_missing_leaf(path)
        .map_err(map_path_error)?;
    if target.exists() {
        return Err(FilesystemError::FileChanged);
    }
    #[cfg(windows)]
    {
        let _parent_guard = self.open_mutation_parent(&target)?;
    }
    #[cfg(not(windows))]
    self.authority
        .revalidate_parent(&target)
        .map_err(map_path_error)?;
    Ok(())
}

pub(crate) fn create_file_for_edit(
    &self,
    path: &str,
    content: &[u8],
) -> Result<(), FilesystemError> {
    let target = self
        .authority
        .resolve_missing_leaf(path)
        .map_err(map_path_error)?;
    #[cfg(windows)]
    let parent_guard = self.open_mutation_parent(&target)?;
    #[cfg(windows)]
    let stable_target = parent_guard
        .final_path()
        .join(target.file_name().ok_or(FilesystemError::InvalidArgument)?);
    #[cfg(not(windows))]
    let stable_target = {
        self.authority
            .revalidate_parent(&target)
            .map_err(map_path_error)?;
        target
    };
    write_new_synced(&stable_target, content).map_err(|error| match error {
        FilesystemError::AlreadyExists => FilesystemError::FileChanged,
        other => other,
    })?;
    match self.authority.revalidate_opened_path(&stable_target) {
        Ok(_) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&stable_target);
            Err(map_path_error(error))
        }
    }
}

pub(crate) fn replace_file_if_sha256(
    &self,
    path: &str,
    expected_sha256: &str,
    content: &[u8],
) -> Result<(), FilesystemError> {
    self.replace_file_if_sha256_with(path, expected_sha256, content, || {})
}

fn replace_file_if_sha256_with<F>(
    &self,
    path: &str,
    expected_sha256: &str,
    content: &[u8],
    before_write: F,
) -> Result<(), FilesystemError>
where
    F: FnOnce(),
{
    if !valid_sha256_hex(expected_sha256) {
        return Err(FilesystemError::InvalidArgument);
    }
    let target = self
        .authority
        .resolve_existing(path)
        .map_err(map_path_error)?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_READ, FILE_GENERIC_WRITE};
        let _parent_guard = self
            .open_directory_chain(target.parent().ok_or(FilesystemError::OutsideAuthority)?)?;
        let target_handle = self
            .authority
            .open_exclusive_validated_handle(&target, FILE_GENERIC_READ | FILE_GENERIC_WRITE)
            .map_err(|error| match error {
                PathAuthorityError::NotFound | PathAuthorityError::InvalidPath => {
                    FilesystemError::FileChanged
                }
                other => map_path_error(other),
            })?;
        let metadata = target_handle.metadata().map_err(|_| FilesystemError::Io)?;
        if !metadata.is_file() || metadata_is_reparse(&metadata) {
            return Err(FilesystemError::InvalidArgument);
        }
        let mut file = target_handle.into_file();
        let original = read_open_file_bytes(&mut file)?;
        if !sha256_bytes(&original).eq_ignore_ascii_case(expected_sha256) {
            return Err(FilesystemError::FileChanged);
        }
        before_write();
        replace_open_file_contents(&mut file, &original, content)
    }
    #[cfg(not(windows))]
    {
        self.authority
            .revalidate_parent(&target)
            .map_err(map_path_error)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&target)
            .map_err(|_| FilesystemError::Io)?;
        let original = read_open_file_bytes(&mut file)?;
        if !sha256_bytes(&original).eq_ignore_ascii_case(expected_sha256) {
            return Err(FilesystemError::FileChanged);
        }
        before_write();
        replace_open_file_contents(&mut file, &original, content)
    }
}

#[cfg(all(test, windows))]
pub(crate) fn replace_file_if_sha256_with_test_hook<F>(
    &self,
    path: &str,
    expected_sha256: &str,
    content: &[u8],
    before_write: F,
) -> Result<(), FilesystemError>
where
    F: FnOnce(),
{
    self.replace_file_if_sha256_with(path, expected_sha256, content, before_write)
}

pub(crate) fn delete_file_if_sha256(
    &self,
    path: &str,
    expected_sha256: &str,
) -> Result<(), FilesystemError> {
    if !valid_sha256_hex(expected_sha256) {
        return Err(FilesystemError::InvalidArgument);
    }
    let target = self
        .authority
        .resolve_existing(path)
        .map_err(map_path_error)?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_GENERIC_READ};
        let _parent_guard = self
            .open_directory_chain(target.parent().ok_or(FilesystemError::OutsideAuthority)?)?;
        let target_handle = self
            .authority
            .open_validated_handle(&target, DELETE | FILE_GENERIC_READ)
            .map_err(map_path_error)?;
        let metadata = target_handle.metadata().map_err(|_| FilesystemError::Io)?;
        if !metadata.is_file() || metadata_is_reparse(&metadata) {
            return Err(FilesystemError::InvalidArgument);
        }
        let mut file = target_handle.into_file();
        let bytes = read_open_file_bytes(&mut file)?;
        if !sha256_bytes(&bytes).eq_ignore_ascii_case(expected_sha256) {
            return Err(FilesystemError::FileChanged);
        }
        delete_raw_handle(file_raw_handle(&file)).map_err(|_| FilesystemError::Io)
    }
    #[cfg(not(windows))]
    {
        self.authority
            .revalidate_parent(&target)
            .map_err(map_path_error)?;
        let bytes = fs::read(&target).map_err(|_| FilesystemError::Io)?;
        if !sha256_bytes(&bytes).eq_ignore_ascii_case(expected_sha256) {
            return Err(FilesystemError::FileChanged);
        }
        fs::remove_file(&target).map_err(|_| FilesystemError::Io)
    }
}

#[cfg(test)]
pub(crate) fn move_file_if_sha256(
    &self,
    source: &str,
    destination: &str,
    expected_sha256: &str,
) -> Result<(), FilesystemError> {
    if !valid_sha256_hex(expected_sha256) {
        return Err(FilesystemError::InvalidArgument);
    }
    let source_path = self
        .authority
        .resolve_existing(source)
        .map_err(map_path_error)?;
    let destination_path = self
        .authority
        .resolve_missing_leaf(destination)
        .map_err(map_path_error)?;
    if destination_path.exists() {
        return Err(FilesystemError::FileChanged);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_GENERIC_READ};
        let _source_parent_guard = self.open_directory_chain(
            source_path
                .parent()
                .ok_or(FilesystemError::OutsideAuthority)?,
        )?;
        let destination_parent_guard = self.open_mutation_parent(&destination_path)?;
        let source_handle = self
            .authority
            .open_validated_handle(&source_path, DELETE | FILE_GENERIC_READ)
            .map_err(map_path_error)?;
        let metadata = source_handle.metadata().map_err(|_| FilesystemError::Io)?;
        if !metadata.is_file() || metadata_is_reparse(&metadata) {
            return Err(FilesystemError::InvalidArgument);
        }
        let mut file = source_handle.into_file();
        let bytes = read_open_file_bytes(&mut file)?;
        if !sha256_bytes(&bytes).eq_ignore_ascii_case(expected_sha256) {
            return Err(FilesystemError::FileChanged);
        }
        let committed = destination_parent_guard.final_path().join(
            destination_path
                .file_name()
                .ok_or(FilesystemError::InvalidArgument)?,
        );
        rename_handle_to_path(file_raw_handle(&file), &committed, false).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                FilesystemError::FileChanged
            } else {
                FilesystemError::Io
            }
        })
    }
    #[cfg(not(windows))]
    {
        self.authority
            .revalidate_parent(&source_path)
            .map_err(map_path_error)?;
        self.authority
            .revalidate_parent(&destination_path)
            .map_err(map_path_error)?;
        let bytes = fs::read(&source_path).map_err(|_| FilesystemError::Io)?;
        if !sha256_bytes(&bytes).eq_ignore_ascii_case(expected_sha256) {
            return Err(FilesystemError::FileChanged);
        }
        fs::rename(source_path, destination_path).map_err(|_| FilesystemError::Io)
    }
}

pub(crate) fn write(
    &self,
    path: &str,
    content: &[u8],
    overwrite: bool,
) -> Result<FilesystemMutationResult, FilesystemError> {
    if content.len() > MAX_INTERNAL_FILE_BYTES {
        return Err(FilesystemError::LimitExceeded);
    }
    let target = self
        .authority
        .resolve_missing_leaf(path)
        .map_err(map_path_error)?;
    let existing = fs::symlink_metadata(&target).ok();
    if let Some(metadata) = &existing {
        if metadata_is_reparse(metadata) || !metadata.is_file() {
            return Err(FilesystemError::OutsideAuthority);
        }
        if !overwrite {
            return Err(FilesystemError::AlreadyExists);
        }
    }
    #[cfg(windows)]
    let parent_handle = self.open_mutation_parent(&target)?;
    #[cfg(windows)]
    let parent = parent_handle.final_path().to_path_buf();
    #[cfg(not(windows))]
    let parent = self
        .authority
        .revalidate_parent(&target)
        .map_err(map_path_error)?;
    let leaf = target
        .file_name()
        .ok_or(FilesystemError::InvalidArgument)?
        .to_os_string();
    let temp = sibling_temp_path(&parent, &target)?;
    let result = (|| {
        write_new_synced(&temp, content)?;
        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::DELETE;
            let temp_handle = self
                .authority
                .open_validated_handle(&temp, DELETE)
                .map_err(map_path_error)?;
            let committed = parent_handle.final_path().join(&leaf);
            self.reject_broker_aliased_existing_target(&committed)?;
            rename_handle_to_path(temp_handle.raw_handle(), &committed, overwrite)
                .map_err(map_rename_error)?;
            Ok(())
        }
        #[cfg(not(windows))]
        atomic_replace(&temp, &target, overwrite)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result?;
    let committed_target = parent.join(&leaf);
    let final_target = self
        .authority
        .revalidate_opened_path(&committed_target)
        .map_err(map_path_error)?;
    Ok(FilesystemMutationResult {
        path: self.display_path(&final_target)?,
        destination: None,
        bytes: content.len() as u64,
        changed: true,
    })
}
}
