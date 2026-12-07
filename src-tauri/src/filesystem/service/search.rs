use super::*;

impl FilesystemService {
pub(crate) fn search(
    &self,
    path: &str,
    options: &FilesystemSearchOptions,
) -> Result<FilesystemListResult, FilesystemError> {
    self.check_cancelled()?;
    validate_walk_bounds(options.max_depth, options.max_entries)?;
    if options.max_results == 0 || options.max_results > MAX_FILESYSTEM_RESULTS {
        return Err(FilesystemError::LimitExceeded);
    }
    if options.pattern.is_empty()
        || !matches!(options.sort_by.as_str(), "path" | "size" | "modified")
        || !matches!(options.sort_order.as_str(), "asc" | "desc")
        || options
            .kind
            .as_deref()
            .is_some_and(|kind| !matches!(kind, "file" | "directory"))
    {
        return Err(FilesystemError::InvalidArgument);
    }
    let depth = if options.recursive {
        options.max_depth
    } else {
        1
    };
    let mut walked = self.list(path, options.recursive, depth, options.max_entries)?;
    walked.entries.retain(|entry| {
        let name = Path::new(&entry.path)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        wildcard_match(&options.pattern, name)
            && options.kind.as_deref().is_none_or(|kind| {
                (kind == "file" && entry.kind == "file")
                    || (kind == "directory" && entry.kind == "directory")
            })
            && options.min_size.is_none_or(|min| entry.size >= min)
            && options.max_size.is_none_or(|max| entry.size <= max)
            && options
                .modified_after_ms
                .is_none_or(|min| entry.modified_ms.is_some_and(|value| value >= min))
            && options
                .modified_before_ms
                .is_none_or(|max| entry.modified_ms.is_some_and(|value| value <= max))
    });
    match options.sort_by.as_str() {
        "size" => walked
            .entries
            .sort_by_key(|entry| (entry.size, entry.path.clone())),
        "modified" => walked
            .entries
            .sort_by_key(|entry| (entry.modified_ms.unwrap_or(0), entry.path.clone())),
        _ => walked.entries.sort_by(|a, b| a.path.cmp(&b.path)),
    }
    if options.sort_order == "desc" {
        walked.entries.reverse();
    }
    if walked.entries.len() > options.max_results {
        walked.entries.truncate(options.max_results);
        walked.truncated = true;
    }
    Ok(walked)
}

pub(crate) fn search_content(
    &self,
    path: &str,
    options: &FilesystemContentSearchOptions,
) -> Result<FilesystemContentSearchResult, FilesystemError> {
    self.check_cancelled()?;
    validate_walk_bounds(options.max_depth, options.max_entries)?;
    if options.pattern.is_empty()
        || options.max_results == 0
        || options.max_results > MAX_FILESYSTEM_RESULTS
        || options.max_file_bytes == 0
        || options.max_file_bytes > MAX_INTERNAL_FILE_BYTES
    {
        return Err(FilesystemError::LimitExceeded);
    }

    let target = self
        .authority
        .resolve_existing(path)
        .map_err(map_path_error)?;
    let metadata = fs::symlink_metadata(&target).map_err(|_| FilesystemError::Io)?;
    if metadata_is_reparse(&metadata) {
        return Err(FilesystemError::OutsideAuthority);
    }

    let (candidates, scanned_entries, truncated) = if metadata.is_file() {
        (
            vec![FilesystemEntry {
                path: self.display_path(&target)?,
                kind: "file",
                size: metadata.len(),
                modified_ms: modified_ms(&metadata),
            }],
            1,
            false,
        )
    } else if metadata.is_dir() {
        let depth = if options.recursive {
            options.max_depth
        } else {
            1
        };
        let walked = self.list(path, options.recursive, depth, options.max_entries)?;
        let scanned_entries = walked.scanned_entries;
        let truncated = walked.truncated;
        (
            walked
                .entries
                .into_iter()
                .filter(|entry| entry.kind == "file")
                .collect(),
            scanned_entries,
            truncated,
        )
    } else {
        return Err(FilesystemError::InvalidArgument);
    };

    let mut result = FilesystemContentSearchResult {
        matches: Vec::new(),
        scanned_entries,
        scanned_files: 0,
        skipped_binary_files: 0,
        skipped_oversized_files: 0,
        truncated,
    };
    for candidate in candidates {
        self.check_cancelled()?;
        result.scanned_files += 1;
        if candidate.size > options.max_file_bytes as u64 {
            result.skipped_oversized_files += 1;
            result.truncated = true;
            continue;
        }
        let bytes = self.read_bytes_bounded(&candidate.path, options.max_file_bytes)?;
        if bytes.contains(&0) {
            result.skipped_binary_files += 1;
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            result.skipped_binary_files += 1;
            continue;
        };
        collect_content_matches(
            &mut result.matches,
            &candidate.path,
            text,
            &options.pattern,
            options.case_sensitive,
            options.max_results,
        );
        if result.matches.len() == options.max_results {
            result.truncated = true;
            break;
        }
    }
    Ok(result)
}
}
