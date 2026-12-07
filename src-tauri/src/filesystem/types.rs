use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use serde::Serialize;

pub(crate) const MAX_FILESYSTEM_READ_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_INTERNAL_FILE_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_FILESYSTEM_ENTRIES: usize = 100_000;
pub(crate) const MAX_FILESYSTEM_RESULTS: usize = 10_000;
pub(crate) const MAX_FILESYSTEM_DEPTH: u32 = 64;

static TEMP_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Default)]
pub(crate) struct FilesystemCancellation(Arc<AtomicBool>);

impl FilesystemCancellation {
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
pub(crate) struct FilesystemHashResult {
    pub path: String,
    pub algorithm: &'static str,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone)]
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
pub(crate) struct FilesystemContentSearchOptions {
    pub recursive: bool,
    pub max_depth: u32,
    pub max_entries: usize,
    pub max_results: usize,
    pub max_file_bytes: usize,
    pub pattern: String,
    pub case_sensitive: bool,
}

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
pub(crate) struct FilesystemContentMatch {
    pub path: String,
    pub line: usize,
    pub column: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FilesystemContentSearchResult {
    pub matches: Vec<FilesystemContentMatch>,
    pub scanned_entries: usize,
    pub scanned_files: usize,
    pub skipped_binary_files: usize,
    pub skipped_oversized_files: usize,
    pub truncated: bool,
}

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
