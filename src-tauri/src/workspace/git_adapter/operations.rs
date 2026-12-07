use super::*;

pub(super) fn git_status(resolver: &GitRepositoryResolver, arguments: &Map<String, Value>) -> Option<Value> {
    let raw = string_arg(arguments, "path").unwrap_or(".");
    let location = match resolver.resolve_existing(raw) {
        Ok(location) => location,
        Err(error) => return Some(resolve_error(error)),
    };
    let resolved = match resolver.repository_for(location) {
        Ok(Some(resolved)) => resolved,
        Ok(None) => return None,
        Err(error) => return Some(resolve_error(error)),
    };
    let max_entries = usize_arg(arguments, "max_entries", 1_000).clamp(1, 10_000);
    let include_untracked = bool_arg(arguments, "include_untracked", true);
    let mut args = vec![
        os("--no-pager"),
        os("status"),
        os("--porcelain=v1"),
        os("-b"),
        os("-z"),
    ];
    if !include_untracked {
        args.push(os("--untracked-files=no"));
    }
    let status = match run_git(&resolved.repository, &args, MAX_CAPTURE_BYTES) {
        Ok(output) if output.exit_code == 0 && !output.timed_out => output,
        Ok(output) => return Some(git_failure(&output)),
        Err(message) => return Some(tool_error("GIT_ERROR", &message)),
    };
    let ((branch, upstream, ahead, behind), mut entries) =
        match parse_status_porcelain_v1_z(&status.output, status.truncated) {
            Ok(parsed) => parsed,
            Err(message) => return Some(tool_error("GIT_ERROR", message)),
        };
    let truncated = status.truncated || entries.len() > max_entries;
    entries.truncate(max_entries);
    let head = run_git(
        &resolved.repository,
        &[os("--no-pager"), os("rev-parse"), os("HEAD")],
        256,
    )
    .ok()
    .filter(|output| output.exit_code == 0)
    .map(|output| String::from_utf8_lossy(&output.output).trim().to_string())
    .filter(|value| !value.is_empty());
    let clean = entries.is_empty();
    let repository_root = resolver
        .authority
        .display_path(&resolved.repository.canonical_root)
        .unwrap_or_else(|_| ".".to_string());
    let payload = json!({
        "is_repo": true,
        "path": resolved.location.display,
        "repository_root": if repository_root.is_empty() { "." } else { repository_root.as_str() },
        "branch": branch,
        "head": head,
        "upstream": upstream,
        "ahead": ahead,
        "behind": behind,
        "clean": clean,
        "entries": entries,
        "truncated": truncated
    });
    Some(tool_success("git_status", payload))
}

pub(super) type BranchStatus = (Option<String>, Option<String>, u64, u64);

pub(super) fn parse_status_porcelain_v1_z(
    bytes: &[u8],
    truncated: bool,
) -> Result<(BranchStatus, Vec<Value>), &'static str> {
    if bytes.is_empty() {
        return Ok(((None, None, 0, 0), Vec::new()));
    }
    if !truncated && bytes.last() != Some(&0) {
        return Err("Git status returned an incomplete machine record");
    }
    let mut records = bytes.split(|byte| *byte == 0).peekable();
    let branch_record = records
        .next()
        .ok_or("Git status omitted its branch record")?;
    let branch_line =
        std::str::from_utf8(branch_record).map_err(|_| "Git status branch is not valid UTF-8")?;
    let branch = parse_branch_line(branch_line);
    let mut entries = Vec::new();
    while let Some(record) = records.next() {
        if record.is_empty() {
            continue;
        }
        if record.len() < 3 || record[2] != b' ' {
            if truncated && records.peek().is_none() {
                break;
            }
            return Err("Git status returned an invalid machine record");
        }
        let index_status = record[0] as char;
        let worktree_status = record[1] as char;
        let path = std::str::from_utf8(&record[3..])
            .map_err(|_| "Git status path is not valid UTF-8")?
            .to_string();
        let rename_or_copy =
            matches!(index_status, 'R' | 'C') || matches!(worktree_status, 'R' | 'C');
        let original_path = if rename_or_copy {
            let original = records
                .next()
                .filter(|record| !record.is_empty())
                .ok_or("Git status omitted the original rename path")?;
            Some(
                std::str::from_utf8(original)
                    .map_err(|_| "Git status original path is not valid UTF-8")?
                    .to_string(),
            )
        } else {
            None
        };
        entries.push(json!({
            "path": path,
            "original_path": original_path,
            "index_status": index_status.to_string(),
            "worktree_status": worktree_status.to_string(),
        }));
    }
    Ok((branch, entries))
}

pub(super) fn git_diff(resolver: &GitRepositoryResolver, arguments: &Map<String, Value>) -> Option<Value> {
    let context_raw = string_arg(arguments, "path").unwrap_or(".");
    let context_location = match resolver.resolve_existing(context_raw) {
        Ok(location) => location,
        Err(error) => return Some(resolve_error(error)),
    };
    let context = match resolver.repository_for(context_location) {
        Ok(Some(resolved)) => resolved,
        Ok(None) => return None,
        Err(error) => return Some(resolve_error(error)),
    };
    let filters = path_filters(arguments);
    let pathspecs = match resolve_pathspecs_in_repository(resolver, &context.repository, &filters) {
        Ok(pathspecs) => pathspecs,
        Err(error) => return Some(resolve_error(error)),
    };
    let staged = bool_arg(arguments, "staged", false);
    let unstaged = bool_arg(arguments, "unstaged", true);
    let context_lines = usize_arg(arguments, "context_lines", 3).min(20);
    let max_bytes =
        usize_arg(arguments, "max_bytes", DEFAULT_TEXT_BYTES).clamp(1, MAX_CAPTURE_BYTES);
    let mut combined = String::new();
    let mut files = Vec::new();
    let mut command_truncated = false;
    for cached in [false, true] {
        if (!cached && !unstaged) || (cached && !staged) {
            continue;
        }
        let repository = &context.repository;
        let mut args = vec![
            os("--no-pager"),
            os("diff"),
            os("--no-ext-diff"),
            os("--no-textconv"),
            os(format!("--unified={context_lines}")),
        ];
        if cached {
            args.push(os("--cached"));
        }
        if !pathspecs.is_empty() {
            args.push(os("--"));
            args.extend(pathspecs.iter().map(os));
        }
        let output = match run_git(repository, &args, max_bytes) {
            Ok(output) if output.exit_code == 0 && !output.timed_out => output,
            Ok(output) => return Some(git_failure(&output)),
            Err(message) => return Some(tool_error("GIT_ERROR", &message)),
        };
        command_truncated |= output.truncated;
        if !combined.is_empty() && !output.output.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&String::from_utf8_lossy(&output.output));

        let mut name_args = vec![
            os("--no-pager"),
            os("diff"),
            os("--no-ext-diff"),
            os("--no-textconv"),
            os("--name-status"),
            os("-z"),
        ];
        let mut numstat_args = vec![
            os("--no-pager"),
            os("diff"),
            os("--no-ext-diff"),
            os("--no-textconv"),
            os("--numstat"),
            os("-z"),
        ];
        if cached {
            name_args.push(os("--cached"));
            numstat_args.push(os("--cached"));
        }
        if !pathspecs.is_empty() {
            name_args.push(os("--"));
            numstat_args.push(os("--"));
            name_args.extend(pathspecs.iter().map(os));
            numstat_args.extend(pathspecs.iter().map(os));
        }
        match machine_file_metadata(repository, &name_args, &numstat_args) {
            Ok(mut batch) => files.append(&mut batch),
            Err(error) => return Some(error),
        }
    }
    let (diff, text_truncated, output_bytes, output_lines) =
        truncate_text(&combined, max_bytes, DEFAULT_MAX_LINES);
    let truncated = command_truncated || text_truncated;
    let warnings = if truncated {
        vec!["diff truncated"]
    } else {
        Vec::<&str>::new()
    };
    Some(tool_success(
        "git_diff",
        json!({
            "diff": diff,
            "files": files,
            "truncated": truncated,
            "truncated_by": if truncated { Value::String("bytes_or_lines".into()) } else { Value::Null },
            "output_bytes": output_bytes,
            "output_lines": output_lines,
            "warnings": warnings
        }),
    ))
}

pub(super) fn git_log(resolver: &GitRepositoryResolver, arguments: &Map<String, Value>) -> Option<Value> {
    let raw = string_arg(arguments, "path").unwrap_or(".");
    let location = match resolver.resolve_existing(raw) {
        Ok(location) => location,
        Err(error) => return Some(resolve_error(error)),
    };
    let resolved = match resolver.repository_for(location) {
        Ok(Some(resolved)) => resolved,
        Ok(None) => return None,
        Err(error) => return Some(resolve_error(error)),
    };
    let reference = string_arg(arguments, "ref").unwrap_or("HEAD");
    if !valid_git_ref(reference) {
        return Some(tool_error("INVALID_ARGUMENT", "无效 Git ref"));
    }
    let max_count = usize_arg(arguments, "max_count", 20).clamp(1, 100);
    let skip = usize_arg(arguments, "skip", 0);
    let args = vec![
        os("--no-pager"),
        os("log"),
        os(format!("--max-count={}", max_count + 1)),
        os(format!("--skip={skip}")),
        os("--date=iso-strict"),
        os("--pretty=format:%H%x1f%h%x1f%an%x1f%ae%x1f%ad%x1f%s%x1e"),
        os(reference),
    ];
    let output = match run_git(&resolved.repository, &args, MAX_CAPTURE_BYTES) {
        Ok(output) if output.exit_code == 0 && !output.timed_out => output,
        Ok(output) => return Some(git_failure(&output)),
        Err(message) => return Some(tool_error("GIT_ERROR", &message)),
    };
    let text = String::from_utf8_lossy(&output.output);
    let mut commits = text
        .split('\x1e')
        .filter_map(|record| {
            let fields = record
                .trim_matches(['\r', '\n'])
                .split('\x1f')
                .collect::<Vec<_>>();
            (fields.len() >= 6).then(|| {
                json!({
                    "hash": fields[0], "short_hash": fields[1], "author_name": fields[2],
                    "author_email": fields[3], "author_date": fields[4], "subject": fields[5]
                })
            })
        })
        .collect::<Vec<_>>();
    let truncated = output.truncated || commits.len() > max_count;
    commits.truncate(max_count);
    let next_action = truncated.then(|| json!({
        "tool": "git_log",
        "arguments": {"path": raw, "ref": reference, "max_count": max_count, "skip": skip + max_count}
    }));
    Some(tool_success(
        "git_log",
        json!({
            "is_repo": true,
            "ref": reference,
            "path": resolved.location.display,
            "max_count": max_count,
            "skip": skip,
            "commits": commits,
            "truncated": truncated,
            "warnings": if output.truncated { vec!["git log output truncated"] } else { Vec::<&str>::new() },
            "next_action": next_action
        }),
    ))
}

pub(super) fn git_show(resolver: &GitRepositoryResolver, arguments: &Map<String, Value>) -> Option<Value> {
    let context_raw = string_arg(arguments, "path").unwrap_or(".");
    let context_location = match resolver.resolve_existing(context_raw) {
        Ok(location) => location,
        Err(error) => return Some(resolve_error(error)),
    };
    let context = match resolver.repository_for(context_location) {
        Ok(Some(resolved)) => resolved,
        Ok(None) => return None,
        Err(error) => return Some(resolve_error(error)),
    };
    let filters = path_filters(arguments);
    let pathspecs = match resolve_pathspecs_in_repository(resolver, &context.repository, &filters) {
        Ok(pathspecs) => pathspecs,
        Err(error) => return Some(resolve_error(error)),
    };
    let reference = string_arg(arguments, "rev").unwrap_or("HEAD");
    if !valid_git_ref(reference) {
        return Some(tool_error("INVALID_ARGUMENT", "无效 Git rev"));
    }
    let context_lines = usize_arg(arguments, "context_lines", 3).min(20);
    let max_bytes =
        usize_arg(arguments, "max_bytes", DEFAULT_TEXT_BYTES).clamp(1, MAX_CAPTURE_BYTES);
    let include_patch = bool_arg(arguments, "include_patch", true);
    let mut args = vec![
        os("--no-pager"),
        os("show"),
        os("--no-ext-diff"),
        os("--no-textconv"),
        os("--format=fuller"),
        os(format!("--unified={context_lines}")),
    ];
    if !include_patch {
        args.push(os("--no-patch"));
    }
    args.push(os(reference));
    if !pathspecs.is_empty() {
        args.push(os("--"));
        args.extend(pathspecs.iter().map(os));
    }
    let output = match run_git(&context.repository, &args, max_bytes) {
        Ok(output) if output.exit_code == 0 && !output.timed_out => output,
        Ok(output) => return Some(git_failure(&output)),
        Err(message) => return Some(tool_error("GIT_ERROR", &message)),
    };
    let raw = String::from_utf8_lossy(&output.output);
    let mut name_args = vec![
        os("--no-pager"),
        os("show"),
        os("--no-ext-diff"),
        os("--no-textconv"),
        os("--format="),
        os("--name-status"),
        os("-z"),
        os(reference),
    ];
    let mut numstat_args = vec![
        os("--no-pager"),
        os("show"),
        os("--no-ext-diff"),
        os("--no-textconv"),
        os("--format="),
        os("--numstat"),
        os("-z"),
        os(reference),
    ];
    if !pathspecs.is_empty() {
        name_args.push(os("--"));
        numstat_args.push(os("--"));
        name_args.extend(pathspecs.iter().map(os));
        numstat_args.extend(pathspecs.iter().map(os));
    }
    let files = match machine_file_metadata(&context.repository, &name_args, &numstat_args) {
        Ok(files) => files,
        Err(error) => return Some(error),
    };
    let (content, text_truncated, output_bytes, output_lines) =
        truncate_text(&raw, max_bytes, DEFAULT_MAX_LINES);
    let truncated = output.truncated || text_truncated;
    Some(tool_success(
        "git_show",
        json!({
            "is_repo": true,
            "rev": reference,
            "content": content,
            "files": files,
            "truncated": truncated,
            "truncated_by": if truncated { Value::String("bytes_or_lines".into()) } else { Value::Null },
            "output_bytes": output_bytes,
            "output_lines": output_lines,
            "warnings": if truncated { vec!["git show output truncated"] } else { Vec::<&str>::new() }
        }),
    ))
}

pub(super) fn git_blame(resolver: &GitRepositoryResolver, arguments: &Map<String, Value>) -> Option<Value> {
    let Some(raw) = string_arg(arguments, "path") else {
        return Some(tool_error("INVALID_ARGUMENT", "git_blame 需要 path"));
    };
    let location = match resolver.resolve_existing(raw) {
        Ok(location) => location,
        Err(error) => return Some(resolve_error(error)),
    };
    if location.is_dir {
        return Some(tool_error("IS_DIRECTORY", "git_blame path 必须是文件"));
    }
    let resolved = match resolver.repository_for(location) {
        Ok(Some(resolved)) => resolved,
        Ok(None) => return None,
        Err(error) => return Some(resolve_error(error)),
    };
    let Some(pathspec) = resolved.pathspec.as_deref() else {
        return Some(tool_error(
            "INVALID_ARGUMENT",
            "git_blame path 必须是仓库文件",
        ));
    };
    let reference = string_arg(arguments, "rev");
    if reference.is_some_and(|value| !valid_git_ref(value)) {
        return Some(tool_error("INVALID_ARGUMENT", "无效 Git rev"));
    }
    let start_line = usize_arg(arguments, "start_line", 1).max(1);
    let max_lines = usize_arg(arguments, "max_lines", 200).clamp(1, 2_000);
    let requested_end = arguments
        .get("end_line")
        .and_then(Value::as_u64)
        .map(|value| value as usize);
    let max_end = start_line.saturating_add(max_lines).saturating_sub(1);
    let requested_end = requested_end.unwrap_or(max_end);
    if requested_end < start_line {
        return Some(tool_error(
            "INVALID_ARGUMENT",
            "end_line 不能小于 start_line",
        ));
    }
    let end_line = requested_end.min(max_end);
    let mut args = vec![
        os("--no-pager"),
        os("blame"),
        os("--line-porcelain"),
        os("--no-textconv"),
        os("-L"),
        os(format!("{start_line},{end_line}")),
    ];
    if let Some(reference) = reference {
        args.push(os(reference));
    }
    args.push(os("--"));
    args.push(os(pathspec));
    let output = match run_git(&resolved.repository, &args, MAX_CAPTURE_BYTES) {
        Ok(output) if output.exit_code == 0 && !output.timed_out => output,
        Ok(output) => return Some(git_failure(&output)),
        Err(message) => return Some(tool_error("GIT_ERROR", &message)),
    };
    let mut lines = parse_blame_porcelain(&String::from_utf8_lossy(&output.output));
    let truncated = output.truncated || requested_end > end_line || lines.len() > max_lines;
    lines.truncate(max_lines);
    let actual_end = lines
        .last()
        .and_then(|line| line.get("line"))
        .and_then(Value::as_u64);
    let next_action = truncated.then(|| json!({
        "tool":"git_blame",
        "arguments":{"path":raw,"rev":reference,"start_line":actual_end.unwrap_or(end_line as u64)+1,"max_lines":max_lines}
    }));
    Some(tool_success(
        "git_blame",
        json!({
            "is_repo": true,
            "path": resolved.location.display,
            "rev": reference,
            "start_line": start_line,
            "end_line": actual_end,
            "max_lines": max_lines,
            "lines": lines,
            "truncated": truncated,
            "warnings": if output.truncated { vec!["git blame output truncated"] } else { Vec::<&str>::new() },
            "next_action": next_action
        }),
    ))
}
