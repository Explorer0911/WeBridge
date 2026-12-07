use super::*;

pub(super) fn resolve_error(error: ResolveError) -> Value {
    match error {
        ResolveError::NotFound => tool_error("NOT_FOUND", "Git 路径不存在"),
        ResolveError::OutsideWorkspace | ResolveError::ReparseEscape => {
            tool_error("OUTSIDE_WORKSPACE", "Git 路径超出已授权工作区")
        }
        ResolveError::RepositoryMismatch => {
            tool_error("INVALID_ARGUMENT", "Git 路径不属于同一仓库")
        }
        ResolveError::InvalidRepository => tool_error("GIT_ERROR", "Git 仓库元数据无效"),
        ResolveError::InvalidPath => tool_error("INVALID_ARGUMENT", "Git 路径无效"),
    }
}

pub(super) fn authority_error(error: PathAuthorityError) -> ResolveError {
    match error {
        PathAuthorityError::InvalidPath => ResolveError::InvalidPath,
        PathAuthorityError::NotFound => ResolveError::NotFound,
        PathAuthorityError::OutsideAuthority => ResolveError::OutsideWorkspace,
    }
}

#[derive(Debug)]
pub(super) struct GitOutput {
    pub(super) exit_code: u32,
    pub(super) output: Vec<u8>,
    pub(super) truncated: bool,
    pub(super) timed_out: bool,
}

pub(super) fn run_git(
    repository: &GitRepository,
    args: &[OsString],
    max_bytes: usize,
) -> Result<GitOutput, String> {
    let executable = find_git_executable().ok_or_else(|| "找不到可执行的 git.exe".to_string())?;
    let output = run_bounded_command(
        &executable,
        args,
        &repository.execution_root,
        GIT_TIMEOUT,
        max_bytes.clamp(1, MAX_CAPTURE_BYTES),
    )
    .map_err(|error| format!("Git 进程执行失败: {error}"))?;
    Ok(GitOutput {
        exit_code: output.exit_code,
        output: output.output,
        truncated: output.truncated,
        timed_out: output.timed_out,
    })
}

pub(super) fn find_git_executable() -> Option<PathBuf> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .filter(|directory| directory.is_absolute() && !is_verbatim_path(directory))
        .map(|directory| directory.join("git.exe"))
        .find(|candidate| !is_verbatim_path(candidate) && candidate.is_file())
}

pub(super) fn git_failure(output: &GitOutput) -> Value {
    if output.timed_out {
        return tool_error("GIT_TIMEOUT", "Git 命令执行超时");
    }
    let message = String::from_utf8_lossy(&output.output);
    let message = message.trim();
    tool_error(
        "GIT_ERROR",
        if message.is_empty() {
            "Git 命令执行失败"
        } else {
            message
        },
    )
}

pub(super) fn tool_success(name: &str, mut payload: Value) -> Value {
    if let Some(object) = payload.as_object_mut() {
        object.insert("ok".into(), Value::Bool(true));
    }
    let text = render_text(name, &payload);
    json!({
        "content": [{"type":"text","text":text}],
        "structuredContent": payload,
        "isError": false
    })
}

pub(super) fn tool_error(code: &str, message: &str) -> Value {
    let payload = json!({
        "ok": false,
        "error": {"code":code,"message":message,"category":"runtime","retryable":false,"details":{}}
    });
    json!({
        "content": [{"type":"text","text":format!("{code}: {message}")}],
        "structuredContent": payload,
        "isError": true
    })
}

pub(super) fn render_text(name: &str, payload: &Value) -> String {
    match name {
        "git_status" => {
            let branch = payload
                .get("branch")
                .and_then(Value::as_str)
                .unwrap_or("detached");
            let entries = payload
                .get("entries")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut lines = vec![format!("## {branch}")];
            for entry in entries {
                lines.push(format!(
                    "{}{} {}",
                    entry
                        .get("index_status")
                        .and_then(Value::as_str)
                        .unwrap_or(" "),
                    entry
                        .get("worktree_status")
                        .and_then(Value::as_str)
                        .unwrap_or(" "),
                    entry.get("path").and_then(Value::as_str).unwrap_or("")
                ));
            }
            if lines.len() == 1 {
                lines.push("Working tree clean.".into());
            }
            lines.join("\n")
        }
        "git_diff" => payload
            .get("diff")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or("No diff.")
            .to_string(),
        "git_show" => payload
            .get("content")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or("No output.")
            .to_string(),
        "git_log" => payload
            .get("commits")
            .and_then(Value::as_array)
            .map(|commits| {
                commits
                    .iter()
                    .map(|commit| {
                        format!(
                            "{} {}",
                            commit
                                .get("short_hash")
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                            commit.get("subject").and_then(Value::as_str).unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "No commits found.".into()),
        "git_blame" => payload
            .get("lines")
            .and_then(Value::as_array)
            .map(|lines| {
                lines
                    .iter()
                    .map(|line| {
                        format!(
                            "{} {} {}",
                            line.get("line").and_then(Value::as_u64).unwrap_or(0),
                            line.get("commit").and_then(Value::as_str).unwrap_or(""),
                            line.get("content").and_then(Value::as_str).unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "No blame lines found.".into()),
        _ => String::new(),
    }
}

pub(super) fn parse_branch_line(line: &str) -> (Option<String>, Option<String>, u64, u64) {
    let raw = line.strip_prefix("## ").unwrap_or(line).trim();
    let raw = raw.strip_prefix("No commits yet on ").unwrap_or(raw);
    let (main, bracket) = raw
        .split_once(" [")
        .map(|(main, tail)| (main, Some(tail.trim_end_matches(']'))))
        .unwrap_or((raw, None));
    let (branch, upstream) = main
        .split_once("...")
        .map(|(branch, upstream)| (branch, Some(upstream)))
        .unwrap_or((main, None));
    let mut ahead = 0;
    let mut behind = 0;
    if let Some(bracket) = bracket {
        for item in bracket.split(',').map(str::trim) {
            if let Some(value) = item.strip_prefix("ahead ") {
                ahead = value.parse().unwrap_or(0);
            }
            if let Some(value) = item.strip_prefix("behind ") {
                behind = value.parse().unwrap_or(0);
            }
        }
    }
    (
        Some(branch.to_string()).filter(|value| !value.is_empty()),
        upstream.map(str::to_string),
        ahead,
        behind,
    )
}

pub(super) fn machine_file_metadata(
    repository: &GitRepository,
    name_status_args: &[OsString],
    numstat_args: &[OsString],
) -> Result<Vec<Value>, Value> {
    let names = run_git(repository, name_status_args, MAX_CAPTURE_BYTES)
        .map_err(|message| tool_error("GIT_ERROR", &message))?;
    if names.exit_code != 0 || names.timed_out {
        return Err(git_failure(&names));
    }
    if names.truncated {
        return Err(tool_error(
            "GIT_ERROR",
            "Git file metadata exceeded the bounded capture limit",
        ));
    }
    let numstat = run_git(repository, numstat_args, MAX_CAPTURE_BYTES)
        .map_err(|message| tool_error("GIT_ERROR", &message))?;
    if numstat.exit_code != 0 || numstat.timed_out {
        return Err(git_failure(&numstat));
    }
    if numstat.truncated {
        return Err(tool_error(
            "GIT_ERROR",
            "Git binary metadata exceeded the bounded capture limit",
        ));
    }
    let binaries = parse_numstat_binary_paths_z(&numstat.output);
    let mut files = parse_name_status_z(&names.output);
    for file in &mut files {
        let path = file.get("path").and_then(Value::as_str).unwrap_or_default();
        file["binary"] = Value::Bool(binaries.contains(path));
    }
    Ok(files)
}

pub(super) fn parse_name_status_z(bytes: &[u8]) -> Vec<Value> {
    let fields = bytes
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
        .collect::<Vec<_>>();
    let mut files = Vec::new();
    let mut index = 0usize;
    while index < fields.len() {
        let status = String::from_utf8_lossy(fields[index]);
        index += 1;
        let kind = status.chars().next().unwrap_or('M');
        let path = if matches!(kind, 'R' | 'C') {
            if index + 1 >= fields.len() {
                break;
            }
            index += 1;
            let destination = String::from_utf8_lossy(fields[index]).into_owned();
            index += 1;
            destination
        } else {
            let Some(field) = fields.get(index) else {
                break;
            };
            index += 1;
            String::from_utf8_lossy(field).into_owned()
        };
        let status = match kind {
            'A' => "added",
            'D' => "deleted",
            'R' => "renamed",
            'C' => "copied",
            'T' => "type_changed",
            'U' => "unmerged",
            _ => "modified",
        };
        files.push(json!({"path":path,"status":status,"binary":false}));
    }
    files
}

pub(super) fn parse_numstat_binary_paths_z(bytes: &[u8]) -> HashSet<String> {
    let mut binaries = HashSet::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let Some(end) = bytes[cursor..].iter().position(|byte| *byte == 0) else {
            break;
        };
        let record_end = cursor + end;
        let record = &bytes[cursor..record_end];
        cursor = record_end + 1;
        if record.is_empty() {
            continue;
        }
        let mut parts = record.splitn(3, |byte| *byte == b'\t');
        let added = parts.next().unwrap_or_default();
        let deleted = parts.next().unwrap_or_default();
        let inline_path = parts.next().unwrap_or_default();
        let path = if inline_path.is_empty() {
            let Some(old_end) = bytes[cursor..].iter().position(|byte| *byte == 0) else {
                break;
            };
            cursor += old_end + 1;
            let Some(new_end) = bytes[cursor..].iter().position(|byte| *byte == 0) else {
                break;
            };
            let new_path = &bytes[cursor..cursor + new_end];
            cursor += new_end + 1;
            new_path
        } else {
            inline_path
        };
        if added == b"-" && deleted == b"-" {
            binaries.insert(String::from_utf8_lossy(path).into_owned());
        }
    }
    binaries
}

pub(super) fn parse_blame_porcelain(text: &str) -> Vec<Value> {
    let mut rows = Vec::new();
    let mut current: HashMap<&'static str, Value> = HashMap::new();
    for line in text.lines() {
        if let Some(content) = line.strip_prefix('\t') {
            if !current.is_empty() {
                current.insert("content", Value::String(content.to_string()));
                rows.push(json!({
                    "commit": current.get("commit").cloned().unwrap_or(Value::Null),
                    "original_line": current.get("original_line").cloned().unwrap_or(Value::Null),
                    "line": current.get("line").cloned().unwrap_or(Value::Null),
                    "author": current.get("author").cloned().unwrap_or(Value::Null),
                    "author_mail": current.get("author_mail").cloned().unwrap_or(Value::Null),
                    "author_time": current.get("author_time").cloned().unwrap_or(Value::Null),
                    "summary": current.get("summary").cloned().unwrap_or(Value::Null),
                    "content": current.get("content").cloned().unwrap_or(Value::Null)
                }));
                current.clear();
            }
            continue;
        }
        let fields = line.split_whitespace().collect::<Vec<_>>();
        let hash = fields
            .first()
            .copied()
            .unwrap_or_default()
            .trim_start_matches('^');
        if (hash.len() == 40 && hash.chars().all(|ch| ch.is_ascii_hexdigit())) && fields.len() >= 3
        {
            current.clear();
            current.insert("commit", Value::String(hash.to_string()));
            current.insert(
                "original_line",
                Value::from(fields[1].parse::<u64>().unwrap_or(0)),
            );
            current.insert("line", Value::from(fields[2].parse::<u64>().unwrap_or(0)));
            continue;
        }
        for (prefix, key) in [
            ("author ", "author"),
            ("author-mail ", "author_mail"),
            ("author-time ", "author_time"),
            ("summary ", "summary"),
        ] {
            if let Some(value) = line.strip_prefix(prefix) {
                current.insert(key, Value::String(value.to_string()));
                break;
            }
        }
    }
    rows
}

pub(super) fn truncate_text(text: &str, max_bytes: usize, max_lines: usize) -> (String, bool, usize, usize) {
    let original_bytes = text.len();
    let original_lines = text.lines().count();
    let mut kept = String::new();
    let mut truncated = false;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if index >= max_lines {
            truncated = true;
            break;
        }
        let remaining = max_bytes.saturating_sub(kept.len());
        if line.len() <= remaining {
            kept.push_str(line);
        } else {
            let bytes = line.as_bytes();
            let mut end = remaining.min(bytes.len());
            while end > 0 && !line.is_char_boundary(end) {
                end -= 1;
            }
            kept.push_str(&line[..end]);
            truncated = true;
            break;
        }
    }
    if kept.len() < original_bytes {
        truncated = true;
    }
    (kept, truncated, original_bytes, original_lines)
}

pub(super) fn path_filters(arguments: &Map<String, Value>) -> Vec<String> {
    let mut values = Vec::new();
    if let Some(paths) = arguments.get("paths").and_then(Value::as_array) {
        values.extend(paths.iter().filter_map(Value::as_str).map(str::to_string));
    }
    values
}

pub(super) fn resolve_pathspecs_in_repository(
    resolver: &GitRepositoryResolver,
    repository: &GitRepository,
    filters: &[String],
) -> Result<Vec<String>, ResolveError> {
    let mut pathspecs = Vec::new();
    for raw in filters {
        let location = resolver.resolve_allow_missing(raw)?;
        let Some(resolved) = resolver.repository_for(location)? else {
            return Err(ResolveError::RepositoryMismatch);
        };
        if resolved.repository.canonical_root != repository.canonical_root {
            return Err(ResolveError::RepositoryMismatch);
        }
        if let Some(pathspec) = resolved.pathspec {
            pathspecs.push(pathspec);
        }
    }
    Ok(pathspecs)
}

pub(super) fn valid_git_ref(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-') && !value.contains(['\0', '\n', '\r'])
}

pub(super) fn string_arg<'a>(arguments: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    arguments.get(key).and_then(Value::as_str)
}
pub(super) fn bool_arg(arguments: &Map<String, Value>, key: &str, default: bool) -> bool {
    arguments
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}
pub(super) fn usize_arg(arguments: &Map<String, Value>, key: &str, default: usize) -> usize {
    arguments
        .get(key)
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(default)
}
pub(super) fn os(value: impl AsRef<OsStr>) -> OsString {
    value.as_ref().to_os_string()
}
pub(super) fn path_to_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(windows)]
pub(super) fn is_verbatim_path(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let prefix = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    path.as_os_str().encode_wide().take(prefix.len()).eq(prefix)
}

#[cfg(not(windows))]
pub(super) fn is_verbatim_path(_path: &Path) -> bool {
    false
}
