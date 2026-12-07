use std::fs::{self, DirEntry, File, Metadata, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use sha2::{Digest, Sha256};
use crate::workspace::path_authority::PathAuthorityError;
use super::types::{FilesystemCancellation, FilesystemContentMatch, FilesystemError, MAX_FILESYSTEM_DEPTH, MAX_FILESYSTEM_ENTRIES};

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
pub(crate) struct WorkspacePathGuard {
    _parent_chain: ValidatedDirectoryChain,
    _target: Option<ValidatedPathHandle>,
}

static TEMP_GENERATION: AtomicU64 = AtomicU64::new(1);

fn validate_walk_bounds(max_depth: u32, max_entries: usize) -> Result<(), FilesystemError> {
    if max_depth == 0
        || max_depth > MAX_FILESYSTEM_DEPTH
        || max_entries == 0
        || max_entries > MAX_FILESYSTEM_ENTRIES
    {
        return Err(FilesystemError::LimitExceeded);
    }
    Ok(())
}

fn collect_content_matches(
    matches: &mut Vec<FilesystemContentMatch>,
    path: &str,
    text: &str,
    pattern: &str,
    case_sensitive: bool,
    max_results: usize,
) {
    let needle = if case_sensitive {
        pattern.to_string()
    } else {
        pattern.to_lowercase()
    };
    for (line_index, raw_line) in text.lines().enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let searchable = if case_sensitive {
            line.to_string()
        } else {
            line.to_lowercase()
        };
        for (byte_index, _) in searchable.match_indices(&needle) {
            matches.push(FilesystemContentMatch {
                path: path.to_string(),
                line: line_index + 1,
                column: searchable[..byte_index].chars().count() + 1,
                text: line.chars().take(512).collect(),
            });
            if matches.len() == max_results {
                return;
            }
        }
    }
}

fn read_dir_bounded(
    directory: &Path,
    scanned_entries: &mut usize,
    max_entries: usize,
    cancellation: &FilesystemCancellation,
) -> Result<(Vec<DirEntry>, bool), FilesystemError> {
    let mut read_dir = fs::read_dir(directory).map_err(|_| FilesystemError::Io)?;
    let remaining = max_entries.saturating_sub(*scanned_entries);
    if remaining == 0 {
        return Ok((Vec::new(), true));
    }
    let mut children: Vec<DirEntry> = Vec::with_capacity(remaining.min(1024));
    while children.len() < remaining {
        if cancellation.is_cancelled() {
            return Err(FilesystemError::Cancelled);
        }
        let Some(entry) = read_dir.next() else {
            children.sort_by_key(|entry| entry.file_name());
            return Ok((children, false));
        };
        children.push(entry.map_err(|_| FilesystemError::Io)?);
        *scanned_entries += 1;
    }
    // The physical enumeration budget is exactly max_entries. Once the budget
    // is consumed we fail closed and report possible truncation rather than
    // probing an (N+1)th entry just to distinguish an exact boundary.
    children.sort_by_key(|entry| entry.file_name());
    Ok((children, true))
}

fn directory_has_entry_with_budget(
    directory: &Path,
    scanned_entries: &mut usize,
    max_entries: usize,
    cancellation: &FilesystemCancellation,
) -> Result<bool, FilesystemError> {
    if cancellation.is_cancelled() {
        return Err(FilesystemError::Cancelled);
    }
    if *scanned_entries >= max_entries {
        return Ok(true);
    }
    let mut read_dir = fs::read_dir(directory).map_err(|_| FilesystemError::Io)?;
    let has_entry = read_dir
        .next()
        .transpose()
        .map_err(|_| FilesystemError::Io)?
        .is_some();
    if has_entry {
        *scanned_entries += 1;
    }
    Ok(has_entry)
}

fn map_path_error(error: PathAuthorityError) -> FilesystemError {
    match error {
        PathAuthorityError::InvalidPath => FilesystemError::InvalidArgument,
        PathAuthorityError::NotFound => FilesystemError::NotFound,
        PathAuthorityError::OutsideAuthority => FilesystemError::OutsideAuthority,
    }
}

fn metadata_kind(metadata: &Metadata) -> &'static str {
    if metadata.is_file() {
        "file"
    } else if metadata.is_dir() {
        "directory"
    } else if metadata.file_type().is_symlink() {
        "symlink"
    } else {
        "other"
    }
}

#[cfg(windows)]
fn metadata_is_reparse(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(windows)]
fn windows_path_eq(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(right.to_string_lossy().as_ref())
}

#[cfg(windows)]
fn final_path_targets_webridge_control_plane(path: &Path) -> bool {
    let protected_leaf = path
        .file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "runtime-policy.toml" | "runtime-manifest.toml" | "startup-profile.json"
            )
        });
    if protected_leaf {
        return true;
    }
    if std::env::current_exe()
        .ok()
        .and_then(|value| value.canonicalize().ok())
        .and_then(|value| value.parent().map(Path::to_path_buf))
        .is_some_and(|root| windows_path_is_within(path, &root))
    {
        return true;
    }
    for variable in ["LOCALAPPDATA", "PROGRAMDATA"] {
        let Some(root) = std::env::var_os(variable) else {
            continue;
        };
        for product in [
            "GeminiBridge",
            "GeminiBridge Gemini",
            "Gemini Web Bridge",
            "WeBridge",
        ] {
            let dir = PathBuf::from(&root).join(product);
            let dir = dir.canonicalize().unwrap_or(dir);
            if windows_path_is_within(path, &dir) {
                return true;
            }
        }
    }
    path.components().any(|component| {
        let name = component.as_os_str().to_string_lossy();
        name.eq_ignore_ascii_case("com.geminibridge.desktop")
            || name.eq_ignore_ascii_case("com.geminibridge.gemini.desktop")
            || name.eq_ignore_ascii_case("com.geminiwebbridge.desktop")
            || name.eq_ignore_ascii_case("com.webridge.desktop")
    })
}

#[cfg(windows)]
fn windows_path_is_within(path: &Path, root: &Path) -> bool {
    let mut path = path.components();
    for expected in root.components() {
        let Some(actual) = path.next() else {
            return false;
        };
        if !actual
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(expected.as_os_str().to_string_lossy().as_ref())
        {
            return false;
        }
    }
    true
}

#[cfg(not(windows))]
fn metadata_is_reparse(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

fn modified_ms(metadata: &Metadata) -> Option<u64> {
    metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|value| value.as_millis().min(u64::MAX as u128) as u64)
}

fn sibling_temp_path(parent: &Path, target: &Path) -> Result<PathBuf, FilesystemError> {
    let name = target
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .ok_or(FilesystemError::InvalidArgument)?;
    let generation = TEMP_GENERATION.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    Ok(parent.join(format!(
        ".{name}.webridge-{}-{generation:x}-{nonce:x}.tmp",
        std::process::id()
    )))
}

fn write_new_synced(path: &Path, content: &[u8]) -> Result<(), FilesystemError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    let mut file = options.open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            FilesystemError::AlreadyExists
        } else {
            FilesystemError::Io
        }
    })?;
    if file
        .write_all(content)
        .and_then(|_| file.sync_all())
        .is_err()
    {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(FilesystemError::Io);
    }
    Ok(())
}

#[cfg(windows)]
fn rename_handle_to_path(
    source: windows_sys::Win32::Foundation::HANDLE,
    destination: &Path,
    overwrite: bool,
) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_RENAME_INFO, FileRenameInfo, SetFileInformationByHandle,
    };

    let name = destination.as_os_str().encode_wide().collect::<Vec<_>>();
    if name.is_empty() || name.len() > (u32::MAX as usize / 2) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid destination name",
        ));
    }
    let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let bytes = std::mem::size_of::<FILE_RENAME_INFO>()
        + name.len().saturating_sub(1) * std::mem::size_of::<u16>();
    let words = bytes.div_ceil(std::mem::size_of::<usize>());
    let mut storage = vec![0usize; words];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    unsafe {
        (*info).Anonymous.ReplaceIfExists = overwrite;
        (*info).RootDirectory = std::ptr::null_mut();
        (*info).FileNameLength = (name.len() * std::mem::size_of::<u16>()) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr().cast::<u8>(),
            storage.as_mut_ptr().cast::<u8>().add(offset),
            name.len() * std::mem::size_of::<u16>(),
        );
        if SetFileInformationByHandle(source, FileRenameInfo, info.cast(), bytes as u32) == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(windows)]
fn map_rename_error(error: std::io::Error) -> FilesystemError {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        FilesystemError::AlreadyExists
    } else {
        FilesystemError::Io
    }
}

fn sha256_open_file(
    file: &mut File,
    cancellation: &FilesystemCancellation,
) -> Result<String, FilesystemError> {
    file.seek(SeekFrom::Start(0))
        .map_err(|_| FilesystemError::Io)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancellation.is_cancelled() {
            return Err(FilesystemError::Cancelled);
        }
        let read = file.read(&mut buffer).map_err(|_| FilesystemError::Io)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn copy_with_cancellation<R: Read, W: Write>(
    input: &mut R,
    output: &mut W,
    cancellation: &FilesystemCancellation,
) -> Result<u64, FilesystemError> {
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        if cancellation.is_cancelled() {
            return Err(FilesystemError::Cancelled);
        }
        let read = input.read(&mut buffer).map_err(|_| FilesystemError::Io)?;
        if read == 0 {
            return Ok(total);
        }
        output
            .write_all(&buffer[..read])
            .map_err(|_| FilesystemError::Io)?;
        total = total.saturating_add(read as u64);
    }
}

fn read_open_file_bytes(file: &mut File) -> Result<Vec<u8>, FilesystemError> {
    read_open_file_bytes_with_limit(file, None)
}

fn read_open_file_bytes_with_limit(
    file: &mut File,
    max_bytes: Option<usize>,
) -> Result<Vec<u8>, FilesystemError> {
    file.seek(SeekFrom::Start(0))
        .map_err(|_| FilesystemError::Io)?;
    let mut bytes = Vec::new();
    match max_bytes {
        Some(limit) => {
            let read_limit = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
            Read::by_ref(file)
                .take(read_limit)
                .read_to_end(&mut bytes)
                .map_err(|_| FilesystemError::Io)?;
            if bytes.len() > limit {
                return Err(FilesystemError::LimitExceeded);
            }
        }
        None => {
            file.read_to_end(&mut bytes)
                .map_err(|_| FilesystemError::Io)?;
        }
    }
    Ok(bytes)
}

fn valid_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn replace_open_file_contents(
    file: &mut File,
    original: &[u8],
    updated: &[u8],
) -> Result<(), FilesystemError> {
    let write_result = (|| -> std::io::Result<()> {
        file.seek(SeekFrom::Start(0))?;
        file.write_all(updated)?;
        file.set_len(updated.len() as u64)?;
        file.sync_all()?;
        Ok(())
    })();
    if write_result.is_ok() {
        return Ok(());
    }
    let _ = file.seek(SeekFrom::Start(0));
    let _ = file.write_all(original);
    let _ = file.set_len(original.len() as u64);
    let _ = file.sync_all();
    Err(FilesystemError::Io)
}

#[cfg(windows)]
fn file_raw_handle(file: &File) -> windows_sys::Win32::Foundation::HANDLE {
    use std::os::windows::io::AsRawHandle;
    file.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE
}

#[cfg(windows)]
fn delete_raw_handle(handle: windows_sys::Win32::Foundation::HANDLE) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    if unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn atomic_replace(temp: &Path, target: &Path, overwrite: bool) -> Result<(), FilesystemError> {
    if !overwrite && target.exists() {
        return Err(FilesystemError::AlreadyExists);
    }
    fs::rename(temp, target).map_err(|_| FilesystemError::Io)
}

#[cfg(not(windows))]
fn rename_path(source: &Path, destination: &Path, overwrite: bool) -> std::io::Result<()> {
    if !overwrite && destination.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "destination exists",
        ));
    }
    fs::rename(source, destination)
}

fn is_cross_volume(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        error.raw_os_error() == Some(17)
    }
    #[cfg(not(windows))]
    {
        error.raw_os_error() == Some(18)
    }
}

fn sha256_file(
    path: &Path,
    cancellation: &FilesystemCancellation,
) -> Result<String, FilesystemError> {
    let mut file = File::open(path).map_err(|_| FilesystemError::Io)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancellation.is_cancelled() {
            return Err(FilesystemError::Cancelled);
        }
        let read = file.read(&mut buffer).map_err(|_| FilesystemError::Io)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

type TreeManifestEntry = (String, &'static str, u64, Option<String>);

fn tree_manifest(
    root: &Path,
    max_depth: u32,
    max_entries: usize,
    cancellation: &FilesystemCancellation,
) -> Result<Vec<TreeManifestEntry>, FilesystemError> {
    validate_walk_bounds(max_depth, max_entries)?;
    let root = fs::canonicalize(root).map_err(|_| FilesystemError::NotFound)?;
    let mut manifest = Vec::new();
    let mut stack = vec![(root.clone(), 0u32)];
    let mut scanned = 0usize;
    while let Some((directory, depth)) = stack.pop() {
        if cancellation.is_cancelled() {
            return Err(FilesystemError::Cancelled);
        }
        if depth >= max_depth {
            if directory_has_entry_with_budget(&directory, &mut scanned, max_entries, cancellation)?
            {
                return Err(FilesystemError::LimitExceeded);
            }
            continue;
        }
        let (children, overflow) =
            read_dir_bounded(&directory, &mut scanned, max_entries, cancellation)?;
        if overflow {
            return Err(FilesystemError::LimitExceeded);
        }
        for child in children {
            if cancellation.is_cancelled() {
                return Err(FilesystemError::Cancelled);
            }
            let path = child.path();
            let metadata = fs::symlink_metadata(&path).map_err(|_| FilesystemError::Io)?;
            if metadata_is_reparse(&metadata) {
                return Err(FilesystemError::OutsideAuthority);
            }
            let relative = path
                .strip_prefix(&root)
                .map_err(|_| FilesystemError::OutsideAuthority)?
                .to_string_lossy()
                .replace('\\', "/");
            if metadata.is_file() {
                manifest.push((
                    relative,
                    "file",
                    metadata.len(),
                    Some(sha256_file(&path, cancellation)?),
                ));
            } else if metadata.is_dir() {
                manifest.push((relative, "directory", 0, None));
                if depth + 1 < max_depth {
                    stack.push((path, depth + 1));
                }
            } else {
                return Err(FilesystemError::Unsupported);
            }
        }
    }
    manifest.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(manifest)
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase().into_bytes();
    let value = value.to_ascii_lowercase().into_bytes();
    let (mut p, mut v, mut star, mut checkpoint) = (0usize, 0usize, None, 0usize);
    while v < value.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == value[v]) {
            p += 1;
            v += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            p += 1;
            checkpoint = v;
        } else if let Some(star_index) = star {
            p = star_index + 1;
            checkpoint += 1;
            v = checkpoint;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

fn relative_from_display(root: &str, child: &str) -> Result<String, FilesystemError> {
    if root == "." {
        return Ok(child.to_string());
    }
    child
        .strip_prefix(root)
        .and_then(|value| value.strip_prefix('/'))
        .map(str::to_string)
        .ok_or(FilesystemError::OutsideAuthority)
}

fn join_display(root: &str, relative: &str) -> String {
    if root == "." {
        relative.to_string()
    } else if relative.is_empty() {
        root.to_string()
    } else {
        format!("{}/{}", root.trim_end_matches('/'), relative)
    }
}
