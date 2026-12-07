use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::json;

use crate::mcp::public_contract::public_tool_schema;

use super::super::helpers::run_workspace_filesystem;
use super::super::{AGENT_API_REVISION, FacadeErrorCode, V1_CORE_TOOL_NAMES};

fn temp_workspace(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "webridge-schema43-facade-{label}-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn schema43_filesystem_is_flat_nine_core_contract() {
    assert_eq!(AGENT_API_REVISION, 50);
    assert_eq!(V1_CORE_TOOL_NAMES.len(), 9);
    assert_eq!(V1_CORE_TOOL_NAMES[2], "filesystem");
    let schema = public_tool_schema("filesystem");
    let input = &schema["inputSchema"];
    assert_eq!(input["type"], "object");
    assert!(input.get("oneOf").is_none());
    assert_eq!(input["additionalProperties"], false);
    assert_eq!(input["required"], json!(["action"]));
    assert_eq!(
        input["properties"]["action"]["enum"],
        json!([
            "list",
            "stat",
            "read",
            "write",
            "replace",
            "patch",
            "search",
            "search_content",
            "copy",
            "move",
            "delete",
            "hash"
        ])
    );
    for property in [
        "action",
        "path",
        "source",
        "destination",
        "recursive",
        "max_depth",
        "max_entries",
        "max_results",
        "offset",
        "max_bytes",
        "content",
        "encoding",
        "expected_sha256",
        "old",
        "new",
        "patch",
        "expected_files",
        "pattern",
        "case_sensitive",
        "max_file_bytes",
        "type",
        "min_size",
        "max_size",
        "modified_after",
        "modified_before",
        "sort_by",
        "sort_order",
        "overwrite",
        "calculate_size",
    ] {
        assert!(
            input["properties"].get(property).is_some(),
            "missing {property}"
        );
    }
}

#[test]
fn schema43_workspace_filesystem_executes_and_fails_closed() {
    let root = temp_workspace("io");
    let outside = temp_workspace("outside");
    std::fs::write(outside.join("outside.txt"), b"outside").unwrap();

    let write = run_workspace_filesystem(
        &root,
        json!({"action":"write","path":"note.txt","content":"hello"}),
    )
    .unwrap();
    assert_eq!(write["isError"], false);
    assert_eq!(std::fs::read(root.join("note.txt")).unwrap(), b"hello");

    let read = run_workspace_filesystem(
        &root,
        json!({"action":"read","path":"note.txt","max_bytes":3}),
    )
    .unwrap();
    assert_eq!(read["structuredContent"]["data"]["content"], "hel");
    assert_eq!(read["structuredContent"]["data"]["eof"], false);
    let read_base64 = run_workspace_filesystem(
        &root,
        json!({"action":"read","path":"note.txt","encoding":"base64"}),
    )
    .unwrap();
    assert_eq!(
        read_base64["structuredContent"]["data"]["encoding"],
        "base64"
    );
    assert_eq!(
        STANDARD
            .decode(
                read_base64["structuredContent"]["data"]["content"]
                    .as_str()
                    .unwrap()
            )
            .unwrap(),
        b"hello"
    );

    std::fs::write(root.join("larger.bin"), b"123456789").unwrap();
    let sorted = run_workspace_filesystem(
        &root,
        json!({"action":"list","path":".","sort_by":"size","sort_order":"desc"}),
    )
    .unwrap();
    assert_eq!(
        sorted["structuredContent"]["data"]["entries"][0]["path"],
        "larger.bin"
    );

    let search = run_workspace_filesystem(
        &root,
        json!({"action":"search","path":".","pattern":"*.txt"}),
    )
    .unwrap();
    assert_eq!(
        search["structuredContent"]["data"]["entries"][0]["path"],
        "note.txt"
    );
    std::fs::create_dir(root.join("deep")).unwrap();
    std::fs::write(root.join("deep/nested.txt"), b"nested").unwrap();
    let non_recursive = run_workspace_filesystem(
        &root,
        json!({"action":"search","path":".","pattern":"*.txt"}),
    )
    .unwrap();
    assert_eq!(
        non_recursive["structuredContent"]["data"]["entries"],
        json!([{
            "path":"note.txt",
            "kind":"file",
            "size":5,
            "modified_ms":non_recursive["structuredContent"]["data"]["entries"][0]["modified_ms"].clone()
        }])
    );
    let recursive = run_workspace_filesystem(
        &root,
        json!({"action":"search","path":".","pattern":"*.txt","recursive":true}),
    )
    .unwrap();
    assert_eq!(
        recursive["structuredContent"]["data"]["entries"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );

    std::fs::write(root.join("edit.txt"), b"before\r\ncontext\r\n").unwrap();
    let edit_hash = run_workspace_filesystem(&root, json!({"action":"hash","path":"edit.txt"}))
        .unwrap()["structuredContent"]["data"]["sha256"]
        .clone();
    let replaced = run_workspace_filesystem(
        &root,
        json!({
            "action":"replace",
            "path":"edit.txt",
            "expected_sha256":edit_hash,
            "old":"before",
            "new":"after"
        }),
    )
    .unwrap();
    assert_eq!(replaced["structuredContent"]["data"]["changed"], true);
    assert_eq!(
        std::fs::read(root.join("edit.txt")).unwrap(),
        b"after\r\ncontext\r\n"
    );
    let replaced_hash = replaced["structuredContent"]["data"]["sha256"].clone();
    let rejected = run_workspace_filesystem(
        &root,
        json!({
            "action":"patch",
            "patch":"*** Begin Patch\n*** Update File: edit.txt\n@@\n-after\n+final\n context\n*** Add File: added.txt\n+final added\n*** End Patch",
            "expected_files":{"edit.txt":replaced_hash}
        }),
    )
    .unwrap_err();
    assert_eq!(rejected.code, FacadeErrorCode::InvalidArgument);
    assert_eq!(
        std::fs::read(root.join("edit.txt")).unwrap(),
        b"after\r\ncontext\r\n"
    );
    assert!(!root.join("added.txt").exists());
    let patched = run_workspace_filesystem(
        &root,
        json!({
            "action":"patch",
            "patch":"*** Begin Patch\n*** Update File: edit.txt\n@@\n-after\n+final\n context\n*** End Patch",
            "expected_files":{"edit.txt":replaced_hash}
        }),
    )
    .unwrap();
    assert_eq!(
        patched["structuredContent"]["data"]["affected_files"],
        json!(["edit.txt"])
    );
    run_workspace_filesystem(
        &root,
        json!({
            "action":"patch",
            "patch":"*** Begin Patch\n*** Add File: added.txt\n+final added\n*** End Patch"
        }),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(root.join("edit.txt")).unwrap(),
        b"final\r\ncontext\r\n"
    );
    let content_search = run_workspace_filesystem(
        &root,
        json!({
            "action":"search_content",
            "path":".",
            "pattern":"FINAL",
            "case_sensitive":false,
            "recursive":true
        }),
    )
    .unwrap();
    assert_eq!(
        content_search["structuredContent"]["data"]["matches"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );

    let hash =
        run_workspace_filesystem(&root, json!({"action":"hash","path":"note.txt"})).unwrap();
    assert_eq!(hash["structuredContent"]["data"]["algorithm"], "sha256");

    std::fs::write(root.join("format-source.txt"), b"format").unwrap();
    let absolute_read = run_workspace_filesystem(
        &root,
        json!({"action":"read","path":root.join("format-source.txt").to_string_lossy()}),
    )
    .unwrap();
    assert_eq!(
        absolute_read["structuredContent"]["data"]["path"],
        "format-source.txt"
    );
    let moved = run_workspace_filesystem(
        &root,
        json!({
            "action":"move",
            "source":root.join("format-source.txt").to_string_lossy(),
            "destination":"format-destination.txt"
        }),
    )
    .unwrap();
    assert_eq!(
        moved["structuredContent"]["data"]["path"],
        "format-source.txt"
    );
    assert_eq!(
        moved["structuredContent"]["data"]["destination"],
        "format-destination.txt"
    );
    let deleted = run_workspace_filesystem(
        &root,
        json!({
            "action":"delete",
            "path":root.join("format-destination.txt").to_string_lossy()
        }),
    )
    .unwrap();
    assert_eq!(
        deleted["structuredContent"]["data"]["path"],
        "format-destination.txt"
    );

    assert_eq!(
        run_workspace_filesystem(
            &root,
            json!({"action":"hash","path":"note.txt","recursive":true})
        )
        .unwrap_err()
        .code,
        FacadeErrorCode::InvalidArgument
    );
    assert_eq!(
        run_workspace_filesystem(&root, json!({"action":"write","path":"missing.txt"}))
            .unwrap_err()
            .code,
        FacadeErrorCode::InvalidArgument
    );
    assert_eq!(
        run_workspace_filesystem(
            &root,
            json!({"action":"read","path":outside.join("outside.txt").to_string_lossy()}),
        )
        .unwrap_err()
        .code,
        FacadeErrorCode::WorkspaceDenied
    );

    std::fs::remove_dir_all(root).unwrap();
    std::fs::remove_dir_all(outside).unwrap();
}
