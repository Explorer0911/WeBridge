use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilesystemAction {
    List,
    Stat,
    Read,
    Write,
    Replace,
    Patch,
    Search,
    SearchContent,
    Copy,
    Move,
    Delete,
    Hash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FilesystemRequest {
    pub(crate) action: FilesystemAction,
    pub(crate) path: Option<String>,
    pub(crate) source: Option<String>,
    pub(crate) destination: Option<String>,
    pub(crate) recursive: bool,
    pub(crate) max_depth: u32,
    pub(crate) max_entries: usize,
    pub(crate) max_results: usize,
    pub(crate) offset: u64,
    pub(crate) max_bytes: usize,
    pub(crate) read_encoding: Option<String>,
    pub(crate) content: Option<Vec<u8>>,
    pub(crate) expected_sha256: Option<String>,
    pub(crate) old: Option<String>,
    pub(crate) new: Option<String>,
    pub(crate) patch: Option<String>,
    pub(crate) expected_files: Option<Map<String, Value>>,
    pub(crate) pattern: Option<String>,
    pub(crate) case_sensitive: bool,
    pub(crate) max_file_bytes: usize,
    pub(crate) kind: Option<String>,
    pub(crate) min_size: Option<u64>,
    pub(crate) max_size: Option<u64>,
    pub(crate) modified_after_ms: Option<u64>,
    pub(crate) modified_before_ms: Option<u64>,
    pub(crate) sort_by: String,
    pub(crate) sort_order: String,
    pub(crate) overwrite: bool,
    pub(crate) calculate_size: bool,
}

pub(crate) fn parse_filesystem_request(
    arguments: &Value,
) -> Result<FilesystemRequest, FacadeError> {
    let object = object_args(arguments)?;
    let action = required_string(object, "action")?;
    let mut request = FilesystemRequest {
        action: FilesystemAction::List,
        path: None,
        source: None,
        destination: None,
        recursive: false,
        max_depth: 16,
        max_entries: 10_000,
        max_results: 1_000,
        offset: 0,
        max_bytes: 65_536,
        read_encoding: None,
        content: None,
        expected_sha256: None,
        old: None,
        new: None,
        patch: None,
        expected_files: None,
        pattern: None,
        case_sensitive: true,
        max_file_bytes: 1024 * 1024,
        kind: None,
        min_size: None,
        max_size: None,
        modified_after_ms: None,
        modified_before_ms: None,
        sort_by: "path".into(),
        sort_order: "asc".into(),
        overwrite: false,
        calculate_size: false,
    };
    match action {
        "list" => {
            ensure_only_keys(
                object,
                &[
                    "action",
                    "path",
                    "recursive",
                    "max_depth",
                    "max_entries",
                    "sort_by",
                    "sort_order",
                ],
            )?;
            request.action = FilesystemAction::List;
            request.path = Some(required_string(object, "path")?.to_string());
            request.recursive = optional_bool(object, "recursive", false)?;
            request.max_depth = optional_u32(object, "max_depth", 16)?;
            request.max_entries = optional_usize(object, "max_entries", 1_000)?;
            request.sort_by = optional_choice(object, "sort_by", &["path", "size", "modified"])?
                .unwrap_or_else(|| "path".into());
            request.sort_order = optional_choice(object, "sort_order", &["asc", "desc"])?
                .unwrap_or_else(|| "asc".into());
        }
        "stat" => {
            ensure_only_keys(
                object,
                &[
                    "action",
                    "path",
                    "calculate_size",
                    "max_depth",
                    "max_entries",
                ],
            )?;
            request.action = FilesystemAction::Stat;
            request.path = Some(required_string(object, "path")?.to_string());
            request.calculate_size = optional_bool(object, "calculate_size", false)?;
            request.max_depth = optional_u32(object, "max_depth", 16)?;
            request.max_entries = optional_usize(object, "max_entries", 10_000)?;
        }
        "read" => {
            ensure_only_keys(
                object,
                &["action", "path", "offset", "max_bytes", "encoding"],
            )?;
            request.action = FilesystemAction::Read;
            request.path = Some(required_string(object, "path")?.to_string());
            request.offset = optional_u64(object, "offset", 0)?;
            request.max_bytes = optional_usize(object, "max_bytes", 65_536)?;
            request.read_encoding = optional_choice(object, "encoding", &["utf8", "base64"])?;
        }
        "write" => {
            ensure_only_keys(
                object,
                &["action", "path", "content", "encoding", "overwrite"],
            )?;
            request.action = FilesystemAction::Write;
            request.path = Some(required_string(object, "path")?.to_string());
            let content = required_string(object, "content")?;
            let encoding = optional_choice(object, "encoding", &["utf8", "base64"])?
                .unwrap_or_else(|| "utf8".into());
            request.content = Some(if encoding == "base64" {
                STANDARD.decode(content).map_err(|_| invalid_argument())?
            } else {
                content.as_bytes().to_vec()
            });
            request.overwrite = optional_bool(object, "overwrite", false)?;
        }
        "replace" => {
            ensure_only_keys(object, &["action", "path", "expected_sha256", "old", "new"])?;
            request.action = FilesystemAction::Replace;
            request.path = Some(required_string(object, "path")?.to_string());
            let expected_sha256 = required_string(object, "expected_sha256")?;
            if !valid_sha256(expected_sha256) {
                return Err(invalid_argument());
            }
            request.expected_sha256 = Some(expected_sha256.to_string());
            let old = required_string(object, "old")?;
            if old.is_empty() {
                return Err(invalid_argument());
            }
            request.old = Some(old.to_string());
            request.new = Some(required_string(object, "new")?.to_string());
        }
        "patch" => {
            ensure_only_keys(object, &["action", "patch", "expected_files"])?;
            request.action = FilesystemAction::Patch;
            let patch = required_string(object, "patch")?;
            if patch.is_empty() || !public_patch_targets_valid(patch) {
                return Err(invalid_argument());
            }
            request.patch = Some(patch.to_string());
            request.expected_files = object
                .get("expected_files")
                .map(|value| {
                    let values = value.as_object().ok_or_else(invalid_argument)?;
                    if values.iter().any(|(path, hash)| {
                        !workspace_relative_path_valid(path)
                            || !hash.as_str().is_some_and(valid_sha256)
                    }) {
                        return Err(invalid_argument());
                    }
                    Ok(values.clone())
                })
                .transpose()?;
        }
        "search" => {
            ensure_only_keys(
                object,
                &[
                    "action",
                    "path",
                    "pattern",
                    "recursive",
                    "max_depth",
                    "max_entries",
                    "max_results",
                    "type",
                    "min_size",
                    "max_size",
                    "modified_after",
                    "modified_before",
                    "sort_by",
                    "sort_order",
                ],
            )?;
            request.action = FilesystemAction::Search;
            request.path = Some(required_string(object, "path")?.to_string());
            request.pattern = Some(required_string(object, "pattern")?.to_string());
            request.recursive = optional_bool(object, "recursive", false)?;
            request.max_depth = optional_u32(object, "max_depth", 16)?;
            request.max_entries = optional_usize(object, "max_entries", 10_000)?;
            request.max_results = optional_usize(object, "max_results", 1_000)?;
            request.kind = optional_choice(object, "type", &["file", "directory"])?;
            request.min_size = optional_u64_value(object, "min_size")?;
            request.max_size = optional_u64_value(object, "max_size")?;
            request.modified_after_ms = optional_u64_value(object, "modified_after")?;
            request.modified_before_ms = optional_u64_value(object, "modified_before")?;
            request.sort_by = optional_choice(object, "sort_by", &["path", "size", "modified"])?
                .unwrap_or_else(|| "path".into());
            request.sort_order = optional_choice(object, "sort_order", &["asc", "desc"])?
                .unwrap_or_else(|| "asc".into());
        }
        "search_content" => {
            ensure_only_keys(
                object,
                &[
                    "action",
                    "path",
                    "pattern",
                    "recursive",
                    "max_depth",
                    "max_entries",
                    "max_results",
                    "case_sensitive",
                    "max_file_bytes",
                ],
            )?;
            request.action = FilesystemAction::SearchContent;
            request.path = Some(required_string(object, "path")?.to_string());
            request.pattern = Some(required_string(object, "pattern")?.to_string());
            request.recursive = optional_bool(object, "recursive", false)?;
            request.max_depth = optional_u32(object, "max_depth", 16)?;
            request.max_entries = optional_usize(object, "max_entries", 10_000)?;
            request.max_results = optional_usize(object, "max_results", 100)?;
            request.case_sensitive = optional_bool(object, "case_sensitive", true)?;
            request.max_file_bytes = optional_usize(object, "max_file_bytes", 1024 * 1024)?;
        }
        "copy" | "move" => {
            ensure_only_keys(
                object,
                &[
                    "action",
                    "source",
                    "destination",
                    "recursive",
                    "overwrite",
                    "max_depth",
                    "max_entries",
                ],
            )?;
            request.action = if action == "copy" {
                FilesystemAction::Copy
            } else {
                FilesystemAction::Move
            };
            request.source = Some(required_string(object, "source")?.to_string());
            request.destination = Some(required_string(object, "destination")?.to_string());
            request.recursive = optional_bool(object, "recursive", false)?;
            request.overwrite = optional_bool(object, "overwrite", false)?;
            request.max_depth = optional_u32(object, "max_depth", 16)?;
            request.max_entries = optional_usize(object, "max_entries", 10_000)?;
        }
        "delete" => {
            ensure_only_keys(
                object,
                &["action", "path", "recursive", "max_depth", "max_entries"],
            )?;
            request.action = FilesystemAction::Delete;
            request.path = Some(required_string(object, "path")?.to_string());
            request.recursive = optional_bool(object, "recursive", false)?;
            request.max_depth = optional_u32(object, "max_depth", 16)?;
            request.max_entries = optional_usize(object, "max_entries", 10_000)?;
        }
        "hash" => {
            ensure_only_keys(object, &["action", "path"])?;
            request.action = FilesystemAction::Hash;
            request.path = Some(required_string(object, "path")?.to_string());
        }
        _ => return Err(invalid_argument()),
    }
    if request
        .min_size
        .zip(request.max_size)
        .is_some_and(|(min, max)| min > max)
        || request
            .modified_after_ms
            .zip(request.modified_before_ms)
            .is_some_and(|(min, max)| min > max)
    {
        return Err(invalid_argument());
    }
    Ok(request)
}

pub(crate) fn run_workspace_filesystem_with_authority(
    authority: WorkspaceResolver,
    arguments: Value,
    cancellation: FilesystemCancellation,
) -> Result<Value, FacadeError> {
    let request = parse_filesystem_request(&arguments)?;
    let edit_authority = authority.clone();
    let service = FilesystemService::from_authority(authority)
        .map_err(normalize_filesystem_error)?
        .with_cancellation(cancellation);
    let data = match request.action {
        FilesystemAction::List => {
            let mut result = service
                .list(
                    request.path.as_deref().expect("list path parsed"),
                    request.recursive,
                    request.max_depth,
                    request.max_entries,
                )
                .map_err(normalize_filesystem_error)?;
            sort_filesystem_entries(&mut result.entries, &request.sort_by, &request.sort_order);
            serde_json::to_value(result).map_err(|_| command_state_internal_error())?
        }
        FilesystemAction::Stat => {
            let result = service
                .stat(
                    request.path.as_deref().expect("stat path parsed"),
                    request.calculate_size,
                    request.max_depth,
                    request.max_entries,
                )
                .map_err(normalize_filesystem_error)?;
            serde_json::to_value(result).map_err(|_| command_state_internal_error())?
        }
        FilesystemAction::Read => {
            let mut result = service
                .read(
                    request.path.as_deref().expect("read path parsed"),
                    request.offset,
                    request.max_bytes,
                )
                .map_err(normalize_filesystem_error)?;
            match request.read_encoding.as_deref() {
                Some("base64") if result.encoding == "utf8" => {
                    result.content = STANDARD.encode(result.content.as_bytes());
                    result.encoding = "base64";
                }
                Some("utf8") if result.encoding == "base64" => {
                    return Err(FacadeError::new(
                        FacadeErrorCode::InvalidArgument,
                        "requested utf8 encoding for non-UTF-8 file content",
                        false,
                    ));
                }
                _ => {}
            }
            serde_json::to_value(result).map_err(|_| command_state_internal_error())?
        }
        FilesystemAction::Write => {
            let result = service
                .write(
                    request.path.as_deref().expect("write path parsed"),
                    request.content.as_deref().expect("write content parsed"),
                    request.overwrite,
                )
                .map_err(normalize_filesystem_error)?;
            serde_json::to_value(result).map_err(|_| command_state_internal_error())?
        }
        FilesystemAction::Replace => {
            let path = request.path.as_deref().expect("replace path parsed");
            let sha256 = CodingEditService::with_authority(edit_authority)
                .map_err(normalize_coding_edit_error)?
                .replace_exact(
                    path,
                    request
                        .expected_sha256
                        .as_deref()
                        .expect("replace identity parsed"),
                    request.old.as_deref().expect("replace old text parsed"),
                    request.new.as_deref().expect("replace new text parsed"),
                )
                .map_err(normalize_coding_edit_error)?;
            json!({"path":path,"changed":true,"sha256":sha256})
        }
        FilesystemAction::Patch => {
            let edit = CodingEditService::with_authority(edit_authority)
                .map_err(normalize_coding_edit_error)?;
            let patch = request.patch.as_deref().expect("patch parsed");
            let affected_files = match request.expected_files.as_ref() {
                Some(expected) => {
                    let expected = expected
                        .iter()
                        .map(|(path, hash)| {
                            let hash = hash.as_str().filter(|value| valid_sha256(value))?;
                            Some((path.clone(), hash.to_string()))
                        })
                        .collect::<Option<std::collections::BTreeMap<_, _>>>()
                        .ok_or_else(invalid_argument)?;
                    edit.apply_patch(patch, &expected)
                }
                None => edit.apply_patch_to_current(patch),
            }
            .map_err(normalize_coding_edit_error)?;
            json!({"affected_files":affected_files,"changed":true})
        }
        FilesystemAction::Search => {
            let options = FilesystemSearchOptions {
                recursive: request.recursive,
                max_depth: request.max_depth,
                max_entries: request.max_entries,
                max_results: request.max_results,
                pattern: request.pattern.clone().expect("search pattern parsed"),
                kind: request.kind.clone(),
                min_size: request.min_size,
                max_size: request.max_size,
                modified_after_ms: request.modified_after_ms,
                modified_before_ms: request.modified_before_ms,
                sort_by: request.sort_by.clone(),
                sort_order: request.sort_order.clone(),
            };
            let result = service
                .search(
                    request.path.as_deref().expect("search path parsed"),
                    &options,
                )
                .map_err(normalize_filesystem_error)?;
            serde_json::to_value(result).map_err(|_| command_state_internal_error())?
        }
        FilesystemAction::SearchContent => {
            let options = FilesystemContentSearchOptions {
                recursive: request.recursive,
                max_depth: request.max_depth,
                max_entries: request.max_entries,
                max_results: request.max_results,
                max_file_bytes: request.max_file_bytes,
                pattern: request
                    .pattern
                    .clone()
                    .expect("content search pattern parsed"),
                case_sensitive: request.case_sensitive,
            };
            let result = service
                .search_content(
                    request.path.as_deref().expect("content search path parsed"),
                    &options,
                )
                .map_err(normalize_filesystem_error)?;
            serde_json::to_value(result).map_err(|_| command_state_internal_error())?
        }
        FilesystemAction::Copy | FilesystemAction::Move => {
            let source = request.source.as_deref().expect("copy/move source parsed");
            let destination = request
                .destination
                .as_deref()
                .expect("copy/move destination parsed");
            let result = if request.action == FilesystemAction::Copy {
                service.copy(
                    source,
                    destination,
                    request.recursive,
                    request.overwrite,
                    request.max_depth,
                    request.max_entries,
                )
            } else {
                service.move_path(
                    source,
                    destination,
                    request.recursive,
                    request.overwrite,
                    request.max_depth,
                    request.max_entries,
                )
            }
            .map_err(normalize_filesystem_error)?;
            serde_json::to_value(result).map_err(|_| command_state_internal_error())?
        }
        FilesystemAction::Delete => {
            let result = service
                .delete(
                    request.path.as_deref().expect("delete path parsed"),
                    request.recursive,
                    request.max_depth,
                    request.max_entries,
                )
                .map_err(normalize_filesystem_error)?;
            serde_json::to_value(result).map_err(|_| command_state_internal_error())?
        }
        FilesystemAction::Hash => {
            let result = service
                .hash(request.path.as_deref().expect("hash path parsed"))
                .map_err(normalize_filesystem_error)?;
            serde_json::to_value(result).map_err(|_| command_state_internal_error())?
        }
    };
    Ok(stable_success(data, "Filesystem operation completed"))
}

fn sort_filesystem_entries(
    entries: &mut [crate::filesystem::service::FilesystemEntry],
    sort_by: &str,
    sort_order: &str,
) {
    match sort_by {
        "size" => entries.sort_by_key(|entry| (entry.size, entry.path.clone())),
        "modified" => {
            entries.sort_by_key(|entry| (entry.modified_ms.unwrap_or(0), entry.path.clone()))
        }
        _ => entries.sort_by(|left, right| left.path.cmp(&right.path)),
    }
    if sort_order == "desc" {
        entries.reverse();
    }
}
