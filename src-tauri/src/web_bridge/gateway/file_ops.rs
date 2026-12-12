use serde_json::{Value, json};
use std::path::Path;

use crate::filesystem::service::{FilesystemError, FilesystemService};

use super::{
    FindArgs, Gateway, IGNORED_TREE_DIRS, LARGE_SLICE_READ_LIMIT, LIMIT, ListArgs,
    MAX_BATCH_READ_BYTES, MAX_BATCH_READ_FILES, MAX_FIND_RESULTS, MAX_LIST_RESULTS,
    MAX_OUTLINE_ENTRIES, MAX_READ_LINES, MAX_SEARCH_BYTES, OutlineArgs, ReadArgs, ReadFilesArgs,
    SearchArgs, has_valid_segments, is_secret_path, tool_error, tool_result, valid_dir_arg,
    valid_path, valid_text_with_limit,
};
use super::super::oauth::sha256_hex;

pub(super) fn ensure_parent_dirs(
    fs: &FilesystemService,
    rel_path: &str,
) -> Result<(), FilesystemError> {
    let segments: Vec<&str> = rel_path.split('/').collect();
    if segments.len() <= 1 {
        return Ok(());
    }
    let mut prefix = String::new();
    for seg in &segments[..segments.len() - 1] {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(seg);
        match fs.create_directory(&prefix) {
            Ok(_) | Err(FilesystemError::AlreadyExists) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn matches_file_pattern(pattern: &str, rel_path: &str) -> bool {
    let pat = pattern.trim().replace('\\', "/");
    if pat.is_empty() {
        return true;
    }
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    if pat.contains('/') {
        glob_match(&pat, rel_path)
    } else {
        glob_match(&pat, file_name) || glob_match(&pat, rel_path)
    }
}

pub(in crate::web_bridge) fn outline_entries(path: &str, text: &str) -> (Vec<Value>, bool) {
    fn symbol_kind(ext: &str, raw: &str, trimmed: &str) -> Option<&'static str> {
        match ext {
            "md" => {
                let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
                (1..=6).contains(&hashes)
                    .then_some("heading")
                    .filter(|_| trimmed.as_bytes().get(hashes) == Some(&b' '))
            }
            "toml" => {
                if trimmed.starts_with('[') && trimmed.ends_with(']') {
                    Some("section")
                } else if !raw.starts_with([' ', '\t']) && !trimmed.starts_with('#') && trimmed.contains('=') {
                    Some("key")
                } else {
                    None
                }
            }
            "rs" => {
                let s = trimmed
                    .strip_prefix("pub(crate) ")
                    .or_else(|| trimmed.strip_prefix("pub(super) "))
                    .or_else(|| trimmed.strip_prefix("pub "))
                    .unwrap_or(trimmed);
                let s = s.strip_prefix("async ").unwrap_or(s);
                let s = s.strip_prefix("unsafe ").unwrap_or(s);
                if s.starts_with("fn ") {
                    Some("fn")
                } else if s.starts_with("struct ") {
                    Some("struct")
                } else if s.starts_with("enum ") {
                    Some("enum")
                } else if s.starts_with("trait ") {
                    Some("trait")
                } else if s.starts_with("impl") && s[4..].starts_with([' ', '<']) {
                    Some("impl")
                } else if s.starts_with("mod ") {
                    Some("mod")
                } else if s.starts_with("type ") {
                    Some("type")
                } else if s.starts_with("const ") {
                    Some("const")
                } else {
                    None
                }
            }
            "py" => {
                if trimmed.starts_with("def ") || trimmed.starts_with("async def ") {
                    Some("def")
                } else if trimmed.starts_with("class ") {
                    Some("class")
                } else {
                    None
                }
            }
            "go" => {
                if trimmed.starts_with("func ") {
                    Some("func")
                } else if trimmed.starts_with("type ") {
                    Some("type")
                } else {
                    None
                }
            }
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "vue" | "svelte" => {
                let s = trimmed
                    .strip_prefix("export default ")
                    .or_else(|| trimmed.strip_prefix("export "))
                    .unwrap_or(trimmed);
                let s = s.strip_prefix("async ").unwrap_or(s);
                if s.starts_with("function ") {
                    Some("function")
                } else if s.starts_with("class ") {
                    Some("class")
                } else if s.starts_with("interface ") {
                    Some("interface")
                } else if s.starts_with("type ") {
                    Some("type")
                } else if s.starts_with("enum ") {
                    Some("enum")
                } else if trimmed.starts_with("export const ") || trimmed.starts_with("export let ") {
                    Some("export")
                } else {
                    None
                }
            }
            "java" | "kt" | "cs" | "c" | "cc" | "cpp" | "h" | "hpp" => {
                for (kw, kind) in [
                    ("class ", "class"),
                    ("struct ", "struct"),
                    ("interface ", "interface"),
                    ("enum ", "enum"),
                    ("namespace ", "namespace"),
                    ("fun ", "fn"),
                ] {
                    if trimmed.starts_with(kw) || trimmed.contains(&format!(" {kw}")) {
                        return Some(kind);
                    }
                }
                None
            }
            _ => None,
        }
    }

    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut entries = Vec::new();
    let mut truncated = false;

    if ext == "json" {
        let mut depth = 0i32;
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if depth == 1 && trimmed.starts_with('"') && trimmed.contains("\":") {
                if let Some(key) = trimmed.strip_prefix('"').and_then(|s| s.split('"').next()) {
                    entries.push(json!({ "line": idx + 1, "kind": "key", "text": key }));
                    if entries.len() >= MAX_OUTLINE_ENTRIES {
                        truncated = true;
                        break;
                    }
                }
            }
            for ch in trimmed.chars() {
                if ch == '{' {
                    depth += 1;
                } else if ch == '}' {
                    depth -= 1;
                }
            }
        }
    } else {
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(kind) = symbol_kind(&ext, line, trimmed) {
                let preview: String = trimmed.chars().take(160).collect();
                entries.push(json!({ "line": idx + 1, "kind": kind, "text": preview }));
                if entries.len() >= MAX_OUTLINE_ENTRIES {
                    truncated = true;
                    break;
                }
            }
        }
    }
    (entries, truncated)
}

impl Gateway {
    pub(super) fn read_utf8_text_bounded(&self, path: &str, max_bytes: usize) -> Option<String> {
        self.fs
            .read_bytes_bounded(path, max_bytes)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|s| valid_text_with_limit(s, max_bytes))
    }

    pub(super) fn read_utf8_text(&self, path: &str) -> Option<String> {
        self.read_utf8_text_bounded(path, LIMIT)
    }

    pub(super) fn list_files(&self, args: &Value) -> Value {
        self.list_files_bounded(args, None)
    }

    pub(super) fn list_files_bounded(&self, args: &Value, max_entries: Option<usize>) -> Value {
        if !self.allow_list_files {
            return tool_error("Workspace file listing is disabled");
        }
        let Ok(parsed) = serde_json::from_value::<ListArgs>(if args.is_null() {
            json!({})
        } else {
            args.clone()
        }) else {
            return tool_error("Invalid list_workspace_files arguments");
        };
        let Some(dir) = valid_dir_arg(parsed.path.as_deref()) else {
            return tool_error("Invalid or restricted relative directory path");
        };
        let max_depth = parsed.max_depth.unwrap_or(2).clamp(1, 4);
        let Ok(listed) = self.fs.list(dir, true, max_depth, 4000) else {
            return tool_error("Directory is unavailable");
        };
        let mut items = Vec::new();
        let mut truncated = listed.truncated;
        for entry in listed.entries {
            let rel = entry.path.trim_start_matches("./");
            if rel.is_empty() {
                continue;
            }
            let skip = rel.split('/').any(|seg| {
                seg.starts_with('.')
                    || IGNORED_TREE_DIRS
                        .iter()
                        .any(|ignored| seg.eq_ignore_ascii_case(ignored))
            });
            if skip || is_secret_path(rel) {
                continue;
            }
            if entry.kind == "directory" {
                if !has_valid_segments(rel) {
                    continue;
                }
                items.push(json!({ "path": format!("{rel}/"), "kind": "dir" }));
            } else if entry.kind == "file" {
                if !valid_path(rel) {
                    continue;
                }
                items.push(json!({ "path": rel, "kind": "file", "bytes": entry.size }));
            }
            if items.len() >= max_entries.unwrap_or(MAX_LIST_RESULTS).min(MAX_LIST_RESULTS) {
                truncated = true;
                break;
            }
        }
        tool_result(
            json!({
                "root": if dir == "." { "" } else { dir },
                "entries": items,
                "truncated": truncated
            }),
            false,
        )
    }

    pub(super) fn read_file_direct(&self, args: &Value, on_log: &dyn Fn(&str)) -> Value {
        let Ok(parsed) = serde_json::from_value::<ReadArgs>(args.clone()) else {
            return tool_error("Invalid read_file arguments");
        };
        if !valid_path(&parsed.path) {
            return tool_error("Path is restricted or unsupported");
        }
        let is_slice = parsed.start_line.is_some() || parsed.end_line.is_some();
        let max_bytes = if is_slice {
            LARGE_SLICE_READ_LIMIT
        } else {
            LIMIT
        };
        let Some(text) = self.read_utf8_text_bounded(&parsed.path, max_bytes) else {
            return tool_error(if is_slice {
                "File is unavailable, binary, or exceeds 2 MiB"
            } else {
                "File is unavailable, binary, or exceeds 256 KiB (pass start_line/end_line to slice files up to 2 MiB)"
            });
        };
        let sha256 = sha256_hex(&text);
        let lines: Vec<&str> = text.lines().collect();
        let total_lines = lines.len();
        let start = parsed.start_line.unwrap_or(1).max(1);
        let end = parsed
            .end_line
            .unwrap_or_else(|| start.saturating_add(MAX_READ_LINES - 1))
            .min(start.saturating_add(MAX_READ_LINES - 1));
        let mut numbered = String::new();
        let mut last_line = start.saturating_sub(1);
        if start <= total_lines {
            let slice_end = end.min(total_lines);
            for (offset, line) in lines[start - 1..slice_end].iter().enumerate() {
                let ln = start + offset;
                if !numbered.is_empty() {
                    numbered.push('\n');
                }
                use std::fmt::Write as _;
                let _ = write!(&mut numbered, "{ln}|{line}");
                last_line = ln;
            }
        }
        let truncated = last_line < total_lines;
        let next_start_line = truncated.then_some(last_line + 1);
        on_log(&format!("直接读取文件: {}", parsed.path));
        tool_result(
            json!({
                "path": parsed.path,
                "sha256": sha256,
                "total_lines": total_lines,
                "start_line": start,
                "end_line": last_line,
                "truncated": truncated,
                "next_start_line": next_start_line,
                "content": numbered
            }),
            false,
        )
    }

    pub(super) fn read_files_direct(&self, args: &Value, on_log: &dyn Fn(&str)) -> Value {
        let Ok(parsed) = serde_json::from_value::<ReadFilesArgs>(args.clone()) else {
            return tool_error("Invalid read_files arguments");
        };
        let specs: Vec<ReadArgs> = match (parsed.paths, parsed.ranges) {
            (Some(paths), None) => paths
                .into_iter()
                .map(|path| ReadArgs {
                    path,
                    start_line: None,
                    end_line: None,
                })
                .collect(),
            (None, Some(ranges)) => ranges,
            _ => return tool_error("Provide either paths or ranges"),
        };
        if specs.is_empty() || specs.len() > MAX_BATCH_READ_FILES {
            return tool_error("read_files accepts 1..=20 items");
        }
        let mut results = Vec::with_capacity(specs.len());
        let mut total_bytes = 0usize;
        let mut batch_truncated = false;
        for spec in specs {
            if !valid_path(&spec.path) {
                results.push(json!({ "path": spec.path, "error": "Path is restricted or unsupported" }));
                continue;
            }
            let is_slice = spec.start_line.is_some() || spec.end_line.is_some();
            let max_bytes = if is_slice {
                LARGE_SLICE_READ_LIMIT
            } else {
                LIMIT
            };
            let Some(text) = self.read_utf8_text_bounded(&spec.path, max_bytes) else {
                results.push(json!({
                    "path": spec.path,
                    "error": if is_slice {
                        "File is unavailable, binary, or exceeds 2 MiB"
                    } else {
                        "File is unavailable, binary, or exceeds 256 KiB"
                    }
                }));
                continue;
            };
            let sha256 = sha256_hex(&text);
            let lines: Vec<&str> = text.lines().collect();
            let total_lines = lines.len();
            let start = spec.start_line.unwrap_or(1).max(1);
            let end = spec
                .end_line
                .unwrap_or_else(|| start.saturating_add(MAX_READ_LINES - 1))
                .min(start.saturating_add(MAX_READ_LINES - 1));
            let mut numbered = String::new();
            let mut last_line = start.saturating_sub(1);
            let mut hit_budget = false;
            if start <= total_lines {
                let slice_end = end.min(total_lines);
                for (offset, line) in lines[start - 1..slice_end].iter().enumerate() {
                    let ln = start + offset;
                    let add_len = line.len() + 12;
                    if total_bytes + add_len > MAX_BATCH_READ_BYTES && !numbered.is_empty() {
                        hit_budget = true;
                        batch_truncated = true;
                        break;
                    }
                    if !numbered.is_empty() {
                        numbered.push('\n');
                    }
                    use std::fmt::Write as _;
                    let _ = write!(&mut numbered, "{ln}|{line}");
                    total_bytes += add_len;
                    last_line = ln;
                }
            }
            let truncated = last_line < total_lines;
            results.push(json!({
                "path": spec.path,
                "sha256": sha256,
                "total_lines": total_lines,
                "start_line": start,
                "end_line": last_line,
                "truncated": truncated,
                "next_start_line": truncated.then_some(last_line + 1),
                "content": numbered
            }));
            if hit_budget {
                break;
            }
        }
        on_log(&format!("批量读取 {} 个文件", results.len()));
        tool_result(json!({ "files": results, "truncated": batch_truncated }), false)
    }

    pub(super) fn file_outline_direct(&self, args: &Value, on_log: &dyn Fn(&str)) -> Value {
        let Ok(parsed) = serde_json::from_value::<OutlineArgs>(args.clone()) else {
            return tool_error("Invalid file_outline arguments");
        };
        if !valid_path(&parsed.path) {
            return tool_error("Path is restricted or unsupported");
        }
        let Some(text) = self.read_utf8_text(&parsed.path) else {
            return tool_error("File is unavailable, binary, or exceeds 256 KiB");
        };
        let total_lines = text.lines().count();
        let (entries, truncated) = outline_entries(&parsed.path, &text);
        on_log(&format!("提取文件大纲: {} ({} 项)", parsed.path, entries.len()));
        tool_result(
            json!({
                "path": parsed.path,
                "total_lines": total_lines,
                "entries": entries,
                "truncated": truncated
            }),
            false,
        )
    }

    pub(super) fn search_files_direct(&self, args: &Value, on_log: &dyn Fn(&str)) -> Value {
        let Ok(parsed) = serde_json::from_value::<SearchArgs>(args.clone()) else {
            return tool_error("Invalid search_files arguments");
        };
        if parsed.query.is_empty() || parsed.query.len() > 256 {
            return tool_error("Query must be 1..=256 characters");
        }
        let Some(dir) = valid_dir_arg(parsed.path.as_deref()) else {
            return tool_error("Invalid or restricted directory path");
        };
        let Ok(listed) = self.fs.list(dir, true, 6, 4000) else {
            return tool_error("Directory is unavailable");
        };
        let ci = parsed.case_insensitive.unwrap_or(false);
        let needle = if ci {
            parsed.query.to_ascii_lowercase()
        } else {
            parsed.query.clone()
        };
        let file_pattern = parsed.file_pattern.as_deref().unwrap_or("").trim();
        let context_lines = parsed.context_lines.unwrap_or(0).min(5);
        let files_only = parsed.files_only.unwrap_or(false);
        let max_results = parsed.max_results.unwrap_or(50).clamp(1, 100);
        let mut matches = Vec::new();
        let mut total_bytes = 0usize;
        let mut truncated = false;

        'outer: for entry in listed.entries {
            if entry.kind != "file" || entry.size > LIMIT as u64 {
                continue;
            }
            let rel = entry.path.trim_start_matches("./");
            let skip = rel.split('/').any(|seg| {
                seg.starts_with('.')
                    || IGNORED_TREE_DIRS
                        .iter()
                        .any(|ignored| seg.eq_ignore_ascii_case(ignored))
            });
            if skip || !valid_path(rel) || !matches_file_pattern(file_pattern, rel) {
                continue;
            }
            let Some(text) = self.read_utf8_text(rel) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            for (idx, line) in lines.iter().enumerate() {
                let hit = if ci {
                    line.to_ascii_lowercase().contains(&needle)
                } else {
                    line.contains(&needle)
                };
                if hit {
                    if files_only {
                        total_bytes += rel.len() + 16;
                        if total_bytes > MAX_SEARCH_BYTES || matches.len() >= max_results {
                            truncated = true;
                            break 'outer;
                        }
                        matches.push(json!({ "path": rel, "first_line": idx + 1 }));
                        break;
                    }
                    let preview: String = line.chars().take(240).collect();
                    total_bytes += rel.len() + preview.len() + 32;
                    let mut item = json!({
                        "path": rel,
                        "line": idx + 1,
                        "text": preview
                    });
                    if context_lines > 0 {
                        let before_start = idx.saturating_sub(context_lines);
                        let before: Vec<String> = lines[before_start..idx]
                            .iter()
                            .map(|l| l.chars().take(240).collect())
                            .collect();
                        let after_end = (idx + 1 + context_lines).min(lines.len());
                        let after: Vec<String> = lines[idx + 1..after_end]
                            .iter()
                            .map(|l| l.chars().take(240).collect())
                            .collect();
                        total_bytes += before.iter().map(String::len).sum::<usize>()
                            + after.iter().map(String::len).sum::<usize>();
                        item["before"] = json!(before);
                        item["after"] = json!(after);
                    }
                    if total_bytes > MAX_SEARCH_BYTES || matches.len() >= max_results {
                        truncated = true;
                        break 'outer;
                    }
                    matches.push(item);
                }
            }
        }
        on_log(&format!("搜索文件: {} ({} 条匹配)", parsed.query, matches.len()));
        tool_result(
            json!({
                "query": parsed.query,
                "files_only": files_only,
                "matches": matches,
                "truncated": truncated
            }),
            false,
        )
    }

    pub(super) fn find_files_direct(&self, args: &Value, on_log: &dyn Fn(&str)) -> Value {
        let Ok(parsed) = serde_json::from_value::<FindArgs>(args.clone()) else {
            return tool_error("Invalid find_files arguments");
        };
        let pattern = parsed.pattern.trim();
        if pattern.is_empty() || pattern.len() > 256 {
            return tool_error("Pattern must be 1..=256 characters");
        }
        let Some(dir) = valid_dir_arg(parsed.path.as_deref()) else {
            return tool_error("Invalid or restricted directory path");
        };
        let Ok(listed) = self.fs.list(dir, true, 8, 4000) else {
            return tool_error("Directory is unavailable");
        };
        let max_results = parsed.max_results.unwrap_or(100).clamp(1, MAX_FIND_RESULTS);
        let mut files = Vec::new();
        let mut truncated = listed.truncated;
        for entry in listed.entries {
            if entry.kind != "file" {
                continue;
            }
            let rel = entry.path.trim_start_matches("./");
            let skip = rel.split('/').any(|seg| {
                seg.starts_with('.')
                    || IGNORED_TREE_DIRS
                        .iter()
                        .any(|ignored| seg.eq_ignore_ascii_case(ignored))
            });
            if skip || !valid_path(rel) || !matches_file_pattern(pattern, rel) {
                continue;
            }
            files.push(json!({ "path": rel, "bytes": entry.size }));
            if files.len() >= max_results {
                truncated = true;
                break;
            }
        }
        on_log(&format!("查找文件: {pattern} ({} 个)", files.len()));
        tool_result(
            json!({ "pattern": pattern, "files": files, "truncated": truncated }),
            false,
        )
    }
}
