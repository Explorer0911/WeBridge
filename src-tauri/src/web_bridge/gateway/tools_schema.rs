use serde_json::{Value, json};

use super::{
    MAX_BATCH_EDITS, MAX_BATCH_READ_FILES, MAX_FIND_RESULTS, MAX_SHELL_COMMAND_BYTES,
    MAX_SHELL_TIMEOUT_SECS, MIN_SHELL_TIMEOUT_SECS, PermissionLevel, PresetCommand,
    command_exec::resolve_powershell,
};

fn push_shell_overlapping_readonly_tools(list: &mut Vec<Value>, path: &Value) {
    list.push(json!({
        "name": "read_files",
        "description": "Batch-read multiple non-secret UTF-8 workspace files or line ranges in one call (up to 20 items, 64 KiB cumulative output). Provide paths or ranges.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "paths": { "type": "array", "items": { "type": "string" }, "maxItems": MAX_BATCH_READ_FILES },
                "ranges": {
                    "type": "array",
                    "maxItems": MAX_BATCH_READ_FILES,
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": path,
                            "start_line": { "type": "integer", "minimum": 1 },
                            "end_line": { "type": "integer", "minimum": 1 }
                        },
                        "required": ["path"],
                        "additionalProperties": false
                    }
                }
            },
            "additionalProperties": false
        },
        "annotations": { "readOnlyHint": true, "openWorldHint": false }
    }));
    list.push(json!({
        "name": "file_outline",
        "description": "Extract structural symbols (functions, classes, structs, traits, impls, Markdown headings, top-level JSON/TOML keys) with 1-based line numbers.",
        "inputSchema": {
            "type": "object",
            "properties": { "path": path },
            "required": ["path"],
            "additionalProperties": false
        },
        "annotations": { "readOnlyHint": true, "openWorldHint": false }
    }));
    list.push(json!({
        "name": "search_files",
        "description": "Search text across non-secret UTF-8 workspace files. Supports glob file_pattern (e.g. '*.rs'), context_lines (0..5), and files_only.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string" },
                "path": { "type": "string" },
                "file_pattern": { "type": "string" },
                "case_insensitive": { "type": "boolean" },
                "context_lines": { "type": "integer", "minimum": 0, "maximum": 5 },
                "files_only": { "type": "boolean" },
                "max_results": { "type": "integer", "minimum": 1, "maximum": 100 }
            },
            "required": ["query"],
            "additionalProperties": false
        },
        "annotations": { "readOnlyHint": true, "openWorldHint": false }
    }));
    list.push(json!({
        "name": "find_files",
        "description": "Find non-secret workspace files matching a glob pattern (e.g. '*.tsx', '*test*').",
        "inputSchema": {
            "type": "object",
            "properties": {
                "pattern": { "type": "string" },
                "path": { "type": "string" },
                "max_results": { "type": "integer", "minimum": 1, "maximum": MAX_FIND_RESULTS }
            },
            "required": ["pattern"],
            "additionalProperties": false
        },
        "annotations": { "readOnlyHint": true, "openWorldHint": false }
    }));
    list.push(json!({
        "name": "git_status",
        "description": "Read-only git status (--short --branch) in the approved workspace root.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "annotations": { "readOnlyHint": true, "openWorldHint": false }
    }));
    list.push(json!({
        "name": "git_diff",
        "description": "Read-only git diff in the approved workspace root (excludes lockfiles unless path is specified; output capped at 24 KiB).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "staged": { "type": "boolean" },
                "stat_only": { "type": "boolean" }
            },
            "additionalProperties": false
        },
        "annotations": { "readOnlyHint": true, "openWorldHint": false }
    }));
    list.push(json!({
        "name": "git_log",
        "description": "Read-only compact git commit history (up to 50 commits) in the approved workspace root.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 },
                "path": { "type": "string" }
            },
            "additionalProperties": false
        },
        "annotations": { "readOnlyHint": true, "openWorldHint": false }
    }));
}

pub(super) fn tools(
    permission: PermissionLevel,
    allow_list_files: bool,
    shell_enabled: bool,
    shell_auto_approve: bool,
    presets: &[PresetCommand],
    has_tasks: bool,
) -> Value {
    let path = json!({"type":"string","description":"Workspace-relative path using /."});
    let mut list = Vec::new();
    // When direct PowerShell execution is enabled, hide overlapping read-only discovery tools
    // from tools/list to cut per-turn schema tokens and encourage single-turn shell pipelines.
    // Backend dispatch still accepts legacy tool names for existing sessions.
    if allow_list_files && !shell_auto_approve {
        list.push(json!({
            "name": "list_workspace_files",
            "description": "List relative file and directory names in the approved workspace (names and sizes only; never file contents, secret files, or ignored build folders).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional relative directory path under workspace root (omit for root)." },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": 4, "description": "Directory traversal depth from 1 to 4 (default 2)." }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }));
    }

    match permission {
        PermissionLevel::ReadOnly => {
            list.push(json!({"name":"read_file","description":"Read UTF-8 workspace file (<=256 KiB full, <=2 MiB with 1-based start_line/end_line, max 400 lines). Returns numbered lines and SHA-256.","inputSchema":{"type":"object","properties":{"path":path,"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}},"required":["path"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}}));
            push_shell_overlapping_readonly_tools(&mut list, &path);
            return json!({"tools": list});
        }
        PermissionLevel::Approval => {
            list.push(json!({"name":"request_file_read","description":"Request local approval to share a UTF-8 file (<=256 KiB). Returns request_id; check via check_file_request. Use returned SHA-256 for replacement.","inputSchema":{"type":"object","properties":{"path":path},"required":["path"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}}));
            list.push(json!({"name":"request_file_create","description":"Propose a NEW UTF-8 file (<=256 KiB, no overwrite) for local approval. Check request_id via check_file_request.","inputSchema":{"type":"object","properties":{"path":path,"content":{"type":"string"}},"required":["path","content"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":false,"openWorldHint":false}}));
            list.push(json!({"name":"request_file_replace","description":"Propose replacement for a read UTF-8 file (<=256 KiB) with expected_sha256. Wait for local approval via check_file_request.","inputSchema":{"type":"object","properties":{"path":path,"content":{"type":"string"},"expected_sha256":{"type":"string","minLength":64,"maxLength":64}},"required":["path","content","expected_sha256"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false}}));
            list.push(json!({"name":"check_file_request","description":"Check status of a pending approval request. Ask user to approve in WeBridge; do not rapidly poll.","inputSchema":{"type":"object","properties":{"request_id":{"type":"string"}},"required":["request_id"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}}));
        }
        PermissionLevel::AutoRead => {
            list.push(json!({"name":"read_file","description":"Read UTF-8 workspace file (<=256 KiB full, <=2 MiB with 1-based start_line/end_line, max 400 lines). Returns numbered lines and SHA-256.","inputSchema":{"type":"object","properties":{"path":path,"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}},"required":["path"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}}));
            if !shell_auto_approve {
                push_shell_overlapping_readonly_tools(&mut list, &path);
            }
            list.push(json!({"name":"request_file_create","description":"Propose a NEW UTF-8 file (<=256 KiB, no overwrite) for local approval. Check request_id via check_file_request.","inputSchema":{"type":"object","properties":{"path":path,"content":{"type":"string"}},"required":["path","content"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":false,"openWorldHint":false}}));
            list.push(json!({"name":"request_file_replace","description":"Propose replacement for a read UTF-8 file (<=256 KiB) with expected_sha256. Wait for local approval via check_file_request.","inputSchema":{"type":"object","properties":{"path":path,"content":{"type":"string"},"expected_sha256":{"type":"string","minLength":64,"maxLength":64}},"required":["path","content","expected_sha256"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false}}));
            list.push(json!({"name":"check_file_request","description":"Check status of a pending write/create request. Ask user to approve in WeBridge; do not rapidly poll.","inputSchema":{"type":"object","properties":{"request_id":{"type":"string"}},"required":["request_id"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}}));
        }
        PermissionLevel::DirectReadWrite => {
            list.push(json!({"name":"read_file","description":"Read UTF-8 workspace file (<=256 KiB full, <=2 MiB with 1-based start_line/end_line, max 400 lines). Returns numbered lines and SHA-256.","inputSchema":{"type":"object","properties":{"path":path,"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}},"required":["path"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}}));
            if !shell_auto_approve {
                push_shell_overlapping_readonly_tools(&mut list, &path);
            }
            list.push(json!({"name":"write_file","description":"Create/overwrite UTF-8 workspace file (<=256 KiB); creates parent dirs and records Undo.","inputSchema":{"type":"object","properties":{"path":path,"content":{"type":"string"}},"required":["path","content"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false}}));
            list.push(json!({
                "name": "edit_file",
                "description": "Edit UTF-8 file (<=512 KiB) with Undo. Pass old_text/start_line..end_line/insert_after_line + new_text, or atomic edits: [...].",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": path,
                        "old_text": { "type": "string" },
                        "new_text": { "type": "string" },
                        "start_line": { "type": "integer", "minimum": 1 },
                        "end_line": { "type": "integer", "minimum": 1 },
                        "insert_after_line": { "type": "integer", "minimum": 0 },
                        "replace_all": { "type": "boolean" },
                        "edits": {
                            "type": "array",
                            "maxItems": MAX_BATCH_EDITS,
                            "items": {
                                "type": "object",
                                "properties": {
                                    "old_text": { "type": "string" },
                                    "new_text": { "type": "string" },
                                    "start_line": { "type": "integer", "minimum": 1 },
                                    "end_line": { "type": "integer", "minimum": 1 },
                                    "insert_after_line": { "type": "integer", "minimum": 0 },
                                    "replace_all": { "type": "boolean" }
                                },
                                "required": ["new_text"],
                                "additionalProperties": false
                            }
                        }
                    },
                    "required": ["path"],
                    "additionalProperties": false
                },
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
            }));
            list.push(json!({
                "name": "delete_file",
                "description": "Delete UTF-8 workspace file (<=256 KiB) with 1-click Undo.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "path": path },
                    "required": ["path"],
                    "additionalProperties": false
                },
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
            }));
            list.push(json!({
                "name": "move_file",
                "description": "Move/rename UTF-8 workspace file (<=256 KiB, no overwrite) with Undo.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "from": path, "to": path },
                    "required": ["from", "to"],
                    "additionalProperties": false
                },
                "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
            }));
        }
    }

    if permission == PermissionLevel::DirectReadWrite && !shell_auto_approve {
        list.push(json!({
            "name": "check_file_request",
            "description": "Check status of a pending desktop-approved request (e.g. run_powershell). Wait before re-checking; do not rapidly poll.",
            "inputSchema": {
                "type": "object",
                "properties": { "request_id": { "type": "string" } },
                "required": ["request_id"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }));
    }

    let effective_shell_auto = shell_enabled && permission == PermissionLevel::DirectReadWrite && shell_auto_approve;
    let ps_hint = if resolve_powershell().is_pwsh {
        ""
    } else {
        " (PS 5.1: use ';' not '&&'.)"
    };
    if shell_enabled {
        list.push(json!({
            "name":"start_powershell_task",
            "description":if effective_shell_auto {"Start PowerShell asynchronously. Reuse request_key on retry. Use get_preset_task and read_preset_output for progress."}else{"Propose async PowerShell for desktop approval. Reuse request_key on retry; query get_preset_task. No execution before approval."},
            "inputSchema":{"type":"object","properties":{"command":{"type":"string","maxLength":MAX_SHELL_COMMAND_BYTES},"cwd":{"type":"string"},"timeout_sec":{"type":"integer","minimum":MIN_SHELL_TIMEOUT_SECS,"maximum":super::super::tasks::MAX_TIMEOUT_SECS,"default":600},"request_key":{"type":"string","minLength":1,"maxLength":128}},"required":["command","request_key"],"additionalProperties":false},
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false}
        }));
        list.push(json!({
            "name": "run_powershell",
            "description": if effective_shell_auto {
                format!("Run PowerShell directly in workspace (UTF-8, 12 KiB head+tail cap). Batch discovery/search/git/tests with concise filters (Select-String, --short, Select-Object -First); use file tools for edits (Undo).{ps_hint}")
            } else {
                format!("Propose a PowerShell command in workspace for desktop approval. Check request_id via check_file_request. Filter output (12 KiB cap).{ps_hint}")
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "maxLength": MAX_SHELL_COMMAND_BYTES, "description": "PowerShell command/script." },
                    "cwd": { "type": "string", "description": "Relative subdir (default '.')." },
                    "timeout_sec": { "type": "integer", "minimum": MIN_SHELL_TIMEOUT_SECS, "maximum": MAX_SHELL_TIMEOUT_SECS, "description": "Timeout 5..120s (default 60)." }
                },
                "required": ["command"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false }
        }));
    }

    if !presets.is_empty() {
        let names: Vec<&str> = presets.iter().map(|p| p.name.as_str()).collect();
        let summary: Vec<String> = presets
            .iter()
            .map(|p| {
                if p.description.is_empty() {
                    p.name.clone()
                } else {
                    format!("{} ({})", p.name, p.description)
                }
            })
            .collect();
        list.push(json!({
            "name": "run_preset",
            "description": format!(
                "Run a human-allowlisted preset command in the workspace root (no shell, 60s timeout, ANSI-stripped output). Available: {}",
                summary.join(", ")
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "enum": names }
                },
                "required": ["name"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "openWorldHint": false }
        }));
    }

    super::super::tasks::add_tools(&mut list, presets, has_tasks, shell_enabled);
    json!({ "tools": list })
}
