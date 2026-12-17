use serde_json::{Value, json};

use super::file_ops::ensure_parent_dirs;
use super::{
    DeleteArgs, EditArgs, EditOp, Gateway, MAX_BATCH_EDITS, MAX_EDIT_FILE_BYTES, MoveArgs,
    WriteArgs, tool_error, tool_result, valid_path, valid_text, valid_text_with_limit,
};
use super::super::oauth::sha256_hex;

impl Gateway {    pub(super) fn write_file_direct(&mut self, args: &Value, on_log: &dyn Fn(&str)) -> Value {
        let Ok(parsed) = serde_json::from_value::<WriteArgs>(args.clone()) else {
            return tool_error("Invalid write_file arguments");
        };
        if !valid_path(&parsed.path) || !valid_text(&parsed.content) {
            return tool_error(
                "Only approved relative UTF-8 text files up to 256 KiB are supported",
            );
        }
        if ensure_parent_dirs(&self.fs, &parsed.path).is_err() {
            return tool_error("Cannot create parent directories for this path");
        }
        let before = self.read_utf8_text(&parsed.path);
        let created = before.is_none();
        let write_res = if created {
            self.fs
                .create_file_for_edit(&parsed.path, parsed.content.as_bytes())
        } else {
            self.fs
                .write(&parsed.path, parsed.content.as_bytes(), true)
                .map(|_| ())
        };
        if write_res.is_err() {
            return tool_error("Failed to write file");
        }
        let sha256 = sha256_hex(&parsed.content);
        let bytes = parsed.content.len();
        self.record_change(
            if created { "create" } else { "write" },
            &parsed.path,
            before,
            parsed.content,
        );
        on_log(&format!(
            "直接{}文件: {} ({bytes} B)",
            if created { "创建" } else { "写入" },
            parsed.path
        ));
        tool_result(
            json!({
                "state": "applied",
                "path": parsed.path,
                "created": created,
                "bytes": bytes,
                "sha256": sha256
            }),
            false,
        )
    }

    fn apply_single_edit(current: &str, op: &EditOp) -> Result<String, &'static str> {
        if !valid_text(&op.new_text) {
            return Err("Edited text contains unsupported control chars or exceeds 256 KiB");
        }
        match (
            op.old_text.as_deref(),
            op.start_line,
            op.end_line,
            op.insert_after_line,
        ) {
            (Some(old_text), None, None, None) => {
                if old_text.is_empty() {
                    return Err("old_text cannot be empty");
                }
                let replace_all = op.replace_all.unwrap_or(false);
                let exact_count = current.matches(old_text).count();
                if exact_count > 0 {
                    if exact_count > 1 && !replace_all {
                        return Err("old_text matched multiple locations; pass replace_all: true or include more context");
                    }
                    Ok(if replace_all {
                        current.replace(old_text, &op.new_text)
                    } else {
                        current.replacen(old_text, &op.new_text, 1)
                    })
                } else {
                    let norm_before = current.replace("\r\n", "\n");
                    let norm_old = old_text.replace("\r\n", "\n");
                    let norm_new = op.new_text.replace("\r\n", "\n");
                    let norm_count = norm_before.matches(&norm_old).count();
                    if norm_count > 0 {
                        if norm_count > 1 && !replace_all {
                            return Err("old_text matched multiple locations; pass replace_all: true or include more context");
                        }
                        let replaced = if replace_all {
                            norm_before.replace(&norm_old, &norm_new)
                        } else {
                            norm_before.replacen(&norm_old, &norm_new, 1)
                        };
                        return Ok(if current.contains("\r\n") {
                            replaced.replace('\n', "\r\n")
                        } else {
                            replaced
                        });
                    }
                    // Pass 3: trailing-whitespace-insensitive line-block match
                    let old_lines: Vec<&str> = norm_old
                        .split('\n')
                        .map(|l| l.trim_end_matches([' ', '\t']))
                        .collect();
                    let cur_lines: Vec<&str> = norm_before.split('\n').collect();
                    if old_lines.is_empty() || old_lines.len() > cur_lines.len() {
                        return Err("old_text not found in file");
                    }
                    let mut hit_starts = Vec::new();
                    let mut i = 0;
                    while i + old_lines.len() <= cur_lines.len() {
                        let matched = cur_lines[i..i + old_lines.len()]
                            .iter()
                            .zip(old_lines.iter())
                            .all(|(cl, ol)| cl.trim_end_matches([' ', '\t']) == *ol);
                        if matched {
                            hit_starts.push(i);
                            i += old_lines.len();
                        } else {
                            i += 1;
                        }
                    }
                    if hit_starts.is_empty() {
                        return Err("old_text not found in file");
                    }
                    if hit_starts.len() > 1 && !replace_all {
                        return Err("old_text matched multiple locations; pass replace_all: true or include more context");
                    }
                    let new_lines: Vec<&str> = norm_new.split('\n').collect();
                    let mut out_lines: Vec<&str> = Vec::with_capacity(cur_lines.len());
                    let mut cursor = 0;
                    for start in hit_starts {
                        out_lines.extend_from_slice(&cur_lines[cursor..start]);
                        out_lines.extend_from_slice(&new_lines);
                        cursor = start + old_lines.len();
                    }
                    out_lines.extend_from_slice(&cur_lines[cursor..]);
                    let eol = if current.contains("\r\n") { "\r\n" } else { "\n" };
                    Ok(out_lines.join(eol))
                }
            }
            (None, Some(start_line), Some(end_line), None) => {
                if start_line == 0 || end_line < start_line {
                    return Err("Invalid start_line / end_line range");
                }
                let eol = if current.contains("\r\n") { "\r\n" } else { "\n" };
                let trailing_eol = current.ends_with('\n');
                let mut lines: Vec<String> = current
                    .replace("\r\n", "\n")
                    .split('\n')
                    .map(str::to_owned)
                    .collect();
                if trailing_eol && lines.last().is_some_and(String::is_empty) {
                    lines.pop();
                }
                if end_line > lines.len() {
                    return Err("end_line exceeds file line count");
                }
                let replacement_lines: Vec<String> = if op.new_text.is_empty() {
                    Vec::new()
                } else {
                    op.new_text
                        .replace("\r\n", "\n")
                        .split('\n')
                        .map(str::to_owned)
                        .collect()
                };
                lines.splice(start_line - 1..end_line, replacement_lines);
                let mut out = lines.join(eol);
                if trailing_eol && !out.is_empty() {
                    out.push_str(eol);
                }
                Ok(out)
            }
            (None, None, None, Some(after_line)) => {
                let eol = if current.contains("\r\n") { "\r\n" } else { "\n" };
                let trailing_eol = current.ends_with('\n');
                let mut lines: Vec<String> = if current.is_empty() {
                    Vec::new()
                } else {
                    let mut v: Vec<String> = current
                        .replace("\r\n", "\n")
                        .split('\n')
                        .map(str::to_owned)
                        .collect();
                    if trailing_eol && v.last().is_some_and(String::is_empty) {
                        v.pop();
                    }
                    v
                };
                if after_line > lines.len() {
                    return Err("insert_after_line exceeds file line count");
                }
                let insert_lines: Vec<String> = if op.new_text.is_empty() {
                    Vec::new()
                } else {
                    op.new_text
                        .replace("\r\n", "\n")
                        .split('\n')
                        .map(str::to_owned)
                        .collect()
                };
                lines.splice(after_line..after_line, insert_lines);
                let mut out = lines.join(eol);
                if trailing_eol && !out.is_empty() {
                    out.push_str(eol);
                }
                Ok(out)
            }
            _ => Err("Provide old_text, both start_line and end_line, or insert_after_line"),
        }
    }

    pub(super) fn edit_file_direct(&mut self, args: &Value, on_log: &dyn Fn(&str)) -> Value {
        let Ok(parsed) = serde_json::from_value::<EditArgs>(args.clone()) else {
            return tool_error("Invalid edit_file arguments");
        };
        if !valid_path(&parsed.path) {
            return tool_error(
                "Only approved relative UTF-8 text files up to 256 KiB are supported",
            );
        }
        let ops: Vec<EditOp> = match (parsed.edits, parsed.new_text) {
            (Some(edits), None) => {
                if parsed.old_text.is_some()
                    || parsed.start_line.is_some()
                    || parsed.end_line.is_some()
                    || parsed.insert_after_line.is_some()
                    || parsed.replace_all.is_some()
                {
                    return tool_error("Do not combine edits array with top-level edit fields");
                }
                if edits.is_empty() || edits.len() > MAX_BATCH_EDITS {
                    return tool_error("edits array must contain 1..=50 operations");
                }
                edits
            }
            (None, Some(new_text)) => vec![EditOp {
                new_text,
                old_text: parsed.old_text,
                start_line: parsed.start_line,
                end_line: parsed.end_line,
                insert_after_line: parsed.insert_after_line,
                replace_all: parsed.replace_all,
            }],
            _ => return tool_error("Provide either edits array or new_text with target selector"),
        };

        let Some(before) = self.read_utf8_text_bounded(&parsed.path, MAX_EDIT_FILE_BYTES) else {
            return tool_error("File is unavailable, binary, or exceeds 512 KiB");
        };
        let before_sha = sha256_hex(&before);
        let lines_before = before.lines().count();

        let all_line_based = ops.iter().all(|op| {
            op.old_text.is_none()
                && ((op.start_line.is_some() && op.end_line.is_some() && op.insert_after_line.is_none())
                    || (op.start_line.is_none() && op.end_line.is_none() && op.insert_after_line.is_some()))
        });
        let ordered_indices: Vec<usize> = if all_line_based && ops.len() > 1 {
            let mut spans: Vec<(usize, usize, usize, bool)> = Vec::with_capacity(ops.len());
            for (idx, op) in ops.iter().enumerate() {
                if let (Some(s), Some(e)) = (op.start_line, op.end_line) {
                    if s == 0 || e < s {
                        return tool_error("Invalid start_line / end_line range");
                    }
                    spans.push((idx, s, e, false));
                } else if let Some(after) = op.insert_after_line {
                    spans.push((idx, after, after, true));
                }
            }
            spans.sort_by_key(|&(_, s, e, is_ins)| (s, is_ins, e));
            for pair in spans.windows(2) {
                let (_, s1, e1, ins1) = pair[0];
                let (_, s2, _e2, ins2) = pair[1];
                let overlap = match (ins1, ins2) {
                    (false, false) => s2 <= e1,
                    (false, true) => s2 >= s1 && s2 < e1,
                    (true, false) => s1 >= s2,
                    (true, true) => s1 == s2,
                };
                if overlap {
                    return tool_error("Overlapping line ranges in batch edits are not allowed");
                }
            }
            spans.into_iter().rev().map(|(idx, _, _, _)| idx).collect()
        } else {
            (0..ops.len()).collect()
        };

        let mut updated = before.clone();
        for idx in ordered_indices {
            match Self::apply_single_edit(&updated, &ops[idx]) {
                Ok(next) => updated = next,
                Err(msg) => return tool_error(msg),
            }
        }

        if !valid_text_with_limit(&updated, MAX_EDIT_FILE_BYTES) {
            return tool_error("Edited file exceeds 512 KiB limit");
        }
        if self
            .fs
            .replace_file_if_sha256(&parsed.path, &before_sha, updated.as_bytes())
            .is_err()
        {
            return tool_error("File changed concurrently or could not be written");
        }
        let sha256 = sha256_hex(&updated);
        let lines_after = updated.lines().count();
        let edits_applied = ops.len();
        self.record_change("edit", &parsed.path, Some(before), updated);
        on_log(&format!("直接编辑文件: {} ({edits_applied} 处)", parsed.path));
        tool_result(
            json!({
                "state": "applied",
                "path": parsed.path,
                "sha256": sha256,
                "edits_applied": edits_applied,
                "lines_before": lines_before,
                "lines_after": lines_after,
                "next_read_hint": format!("Re-read around lines 1..{} only if verifying unedited context", lines_after)
            }),
            false,
        )
    }

    pub(super) fn delete_file_direct(&mut self, args: &Value, on_log: &dyn Fn(&str)) -> Value {
        let Ok(parsed) = serde_json::from_value::<DeleteArgs>(args.clone()) else {
            return tool_error("Invalid delete_file arguments");
        };
        if !valid_path(&parsed.path) {
            return tool_error("Path is restricted or unsupported");
        }
        let Some(before) = self.read_utf8_text(&parsed.path) else {
            return tool_error("File is unavailable, binary, or exceeds 256 KiB");
        };
        let before_sha = sha256_hex(&before);
        if self.fs.delete_file_if_sha256(&parsed.path, &before_sha).is_err() {
            return tool_error("File changed concurrently or could not be deleted");
        }
        self.record_change("delete", &parsed.path, Some(before), String::new());
        on_log(&format!("直接删除文件: {}", parsed.path));
        tool_result(
            json!({ "state": "deleted", "path": parsed.path, "before_sha256": before_sha }),
            false,
        )
    }

    pub(super) fn move_file_direct(&mut self, args: &Value, on_log: &dyn Fn(&str)) -> Value {
        let Ok(parsed) = serde_json::from_value::<MoveArgs>(args.clone()) else {
            return tool_error("Invalid move_file arguments");
        };
        if !valid_path(&parsed.from) || !valid_path(&parsed.to) {
            return tool_error("Source or destination path is restricted or unsupported");
        }
        if parsed.from.eq_ignore_ascii_case(&parsed.to) {
            return tool_error("Source and destination paths are identical");
        }
        let Some(content) = self.read_utf8_text(&parsed.from) else {
            return tool_error("Source file is unavailable, binary, or exceeds 256 KiB");
        };
        let sha = sha256_hex(&content);
        if ensure_parent_dirs(&self.fs, &parsed.to).is_err() {
            return tool_error("Cannot create parent directories for destination");
        }
        if self.fs.validate_new_file_path(&parsed.to).is_err() {
            return tool_error("Destination file already exists or cannot be created");
        }
        if self
            .fs
            .create_file_for_edit(&parsed.to, content.as_bytes())
            .is_err()
        {
            return tool_error("Failed to create destination file");
        }
        if self.fs.delete_file_if_sha256(&parsed.from, &sha).is_err() {
            let _ = self.fs.delete_file_if_sha256(&parsed.to, &sha);
            return tool_error("Source file changed concurrently; move aborted");
        }
        self.record_change("create", &parsed.to, None, content.clone());
        self.record_change("delete", &parsed.from, Some(content), String::new());
        on_log(&format!("移动文件: {} -> {}", parsed.from, parsed.to));
        tool_result(
            json!({ "state": "moved", "from": parsed.from, "to": parsed.to, "sha256": sha }),
            false,
        )
    }
}
