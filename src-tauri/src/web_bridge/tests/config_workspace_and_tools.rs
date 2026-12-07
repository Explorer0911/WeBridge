use super::*;

#[test]
fn saved_config_round_trips_auto_start_and_preferred_port() {
    let (temp, _) = temp_workspace();
    let cfg_path = temp.0.join(CONFIG_FILE_NAME);
    let cfg = SavedWebBridgeConfig {
        folder: r"D:\work\demo".into(),
        auto_start: true,
        preferred_port: Some(45678),
        presets: vec![PresetCommand {
            name: "unit-test".into(),
            command: "cargo".into(),
            args: vec!["test".into()],
            description: "Run cargo test".into(),
        }],
        ..SavedWebBridgeConfig::default()
    };
    write_saved_config(&cfg_path, &cfg).unwrap();
    let loaded = load_saved_config(&cfg_path);
    assert!(loaded.auto_start);
    assert_eq!(loaded.preferred_port, Some(45678));
    assert_eq!(loaded.presets.len(), 1);
    assert_eq!(loaded.presets[0].name, "unit-test");
}

#[test]
fn start_config_accepts_the_desktop_form_and_defaults_for_old_settings() {
    let config: StartConfig = serde_json::from_value(json!({
        "folder": r"D:\work\demo",
        "tunnelMode": "local",
        "permissionLevel": "autoRead",
        "allowListFiles": true,
        "wakeOnApproval": true,
        "rememberFolders": false,
        "autoStart": true
    }))
    .unwrap();
    assert_eq!(config.tunnel_mode, TunnelMode::Local);
    assert!(!config.remember_folders);
    assert!(config.auto_start);

    let old: SavedWebBridgeConfig = serde_json::from_value(json!({
        "folder": r"D:\work\demo",
        "tunnelMode": "external",
        "recentFolders": [r"D:\work\demo"]
    }))
    .unwrap();
    assert_eq!(old.tunnel_mode, TunnelMode::Tailscale);
    assert!(old.remember_folders);
    assert_eq!(old.recent_folders, [r"D:\work\demo"]);
}

#[test]
fn legacy_config_migrates_each_channel_and_then_keeps_settings_independent() {
    let (temp, _) = temp_workspace();
    let path = temp.0.join(CONFIG_FILE_NAME);
    for (mode, web_auto_start) in [("local", false), ("tailscale", true)] {
        fs::write(
            &path,
            json!({
                "folder": r"D:\work\old",
                "tunnelMode": mode,
                "permissionLevel": "approval",
                "autoStart": true,
            })
            .to_string(),
        )
        .unwrap();
        let mut saved = load_saved_config(&path);
        assert_eq!(saved.local_folder.as_deref(), Some(r"D:\work\old"));
        assert_eq!(
            saved.local_permission_level,
            Some(PermissionLevel::Approval)
        );
        assert_eq!(saved.local_auto_start, Some(true));
        assert_eq!(saved.auto_start, web_auto_start);

        saved.set_workspace(BridgeChannel::Web, r"D:\work\web");
        saved.set_workspace(BridgeChannel::Local, r"D:\work\studio");
        saved.local_auto_start = Some(false);
        saved.local_permission_level = Some(PermissionLevel::AutoRead);
        write_saved_config(&path, &saved).unwrap();
        let saved = load_saved_config(&path);
        assert_eq!(saved.folder, r"D:\work\web");
        assert_eq!(saved.local_folder.as_deref(), Some(r"D:\work\studio"));
        assert_eq!(saved.recent_folders, [r"D:\work\studio", r"D:\work\web"]);
        assert_eq!(saved.permission_level, PermissionLevel::Approval);
        assert_eq!(
            saved.local_permission_level,
            Some(PermissionLevel::AutoRead)
        );
        assert_eq!(saved.auto_start, web_auto_start);
        assert_eq!(saved.local_auto_start, Some(false));
    }
}

#[test]
fn workspace_memory_keeps_manual_entries_and_honors_automatic_recording() {
    let (temp, _) = temp_workspace();
    let cfg_path = temp.0.join(CONFIG_FILE_NAME);
    let mut cfg = SavedWebBridgeConfig::default();
    for index in 0..=MAX_RECENT_FOLDERS {
        cfg.set_workspace(BridgeChannel::Web, &format!(r"D:\work\project-{index}"));
    }
    assert_eq!(cfg.recent_folders.len(), MAX_RECENT_FOLDERS);
    assert!(!cfg.recent_folders.iter().any(|path| path.ends_with("-0")));

    cfg.set_workspace(BridgeChannel::Web, r" d:\work\PROJECT-2 ");
    assert_eq!(cfg.recent_folders[0], r"d:\work\PROJECT-2");
    assert_eq!(
        cfg.recent_folders
            .iter()
            .filter(|path| path.eq_ignore_ascii_case(r"D:\work\project-2"))
            .count(),
        1
    );
    cfg.remember_folders = false;
    let previous = cfg.recent_folders.clone();
    cfg.set_workspace(BridgeChannel::Web, r"D:\work\temporary");
    assert_eq!(cfg.recent_folders, previous);
    assert_eq!(cfg.folder, r"D:\work\temporary");

    let current = cfg.folder.clone();
    record_recent_folder(&mut cfg, &current);
    write_saved_config(&cfg_path, &cfg).unwrap();
    let mut loaded = load_saved_config(&cfg_path);
    assert!(!loaded.remember_folders);
    assert_eq!(loaded.recent_folders[0], current);
    remove_recent_folder(&mut loaded, r"d:\WORK\temporary");
    write_saved_config(&cfg_path, &loaded).unwrap();

    let reloaded = load_saved_config(&cfg_path);
    assert_eq!(reloaded.folder, current);
    assert!(!reloaded.recent_folders.contains(&current));
}

#[test]
fn batch_read_files_and_file_outline_work_and_respect_secret_guard() {
    let (_temp, root) = temp_workspace();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub struct Demo {\n    x: i32,\n}\n\nimpl Demo {\n    pub fn run(&self) {}\n}\n",
    )
    .unwrap();
    fs::write(root.join("README.md"), "# Title\n\n## Usage\nbody\n").unwrap();
    fs::write(root.join("config.json"), "{\n  \"name\": \"demo\",\n  \"version\": \"1.0\"\n}\n")
        .unwrap();
    fs::write(root.join(".env"), "API_KEY=secret").unwrap();

    let gateway = Mutex::new(Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::AutoRead,
        true,
    ));
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    let call = |name: &str, args: Value| {
        let res = init_session_and_call(
            &gateway,
            &auth,
            &token,
            base,
            "tools/call",
            json!({ "name": name, "arguments": args }),
        )["result"]
            .clone();
        let text = res["content"][0]["text"].as_str().unwrap();
        (
            res["isError"].as_bool().unwrap_or(false),
            serde_json::from_str::<Value>(text).unwrap(),
        )
    };

    let (err, batch) = call("read_files", json!({ "paths": ["README.md", ".env"] }));
    assert!(!err);
    let files = batch["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert!(files[0]["content"].as_str().unwrap().contains("1|# Title"));
    assert!(files[1].get("error").is_some());

    let (err, ranged) = call(
        "read_files",
        json!({ "ranges": [{ "path": "src/lib.rs", "start_line": 5, "end_line": 7 }] }),
    );
    assert!(!err);
    assert!(ranged["files"][0]["content"]
        .as_str()
        .unwrap()
        .contains("5|impl Demo"));

    let (err, rs_outline) = call("file_outline", json!({ "path": "src/lib.rs" }));
    assert!(!err);
    let kinds: Vec<&str> = rs_outline["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"struct"));
    assert!(kinds.contains(&"impl"));
    assert!(kinds.contains(&"fn"));

    let (err, md_outline) = call("file_outline", json!({ "path": "README.md" }));
    assert!(!err);
    assert_eq!(md_outline["entries"].as_array().unwrap().len(), 2);

    let (err, json_outline) = call("file_outline", json!({ "path": "config.json" }));
    assert!(!err);
    assert_eq!(json_outline["entries"].as_array().unwrap().len(), 2);

    let (err, _) = call("file_outline", json!({ "path": ".env" }));
    assert!(err);
}

#[test]
fn batch_edit_file_applies_bottom_up_rejects_overlaps_and_records_single_undo() {
    let (_temp, root) = temp_workspace();
    let original = "line1\nline2\nline3\nline4\nline5\n";
    fs::write(root.join("notes.txt"), original).unwrap();

    let gateway = Mutex::new(Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    ));
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    let call = |name: &str, args: Value| {
        let res = init_session_and_call(
            &gateway,
            &auth,
            &token,
            base,
            "tools/call",
            json!({ "name": name, "arguments": args }),
        )["result"]
            .clone();
        let text = res["content"][0]["text"].as_str().unwrap();
        (
            res["isError"].as_bool().unwrap_or(false),
            serde_json::from_str::<Value>(text).unwrap(),
        )
    };

    // Overlapping ranges rejected atomically
    let (err, _) = call(
        "edit_file",
        json!({
            "path": "notes.txt",
            "edits": [
                { "start_line": 1, "end_line": 3, "new_text": "A" },
                { "start_line": 3, "end_line": 4, "new_text": "B" }
            ]
        }),
    );
    assert!(err);
    assert_eq!(fs::read_to_string(root.join("notes.txt")).unwrap(), original);

    // Non-overlapping batch + insert_after_line applies bottom-up with a single Undo snapshot
    let (err, res) = call(
        "edit_file",
        json!({
            "path": "notes.txt",
            "edits": [
                { "start_line": 2, "end_line": 2, "new_text": "line2_a\nline2_b" },
                { "insert_after_line": 4, "new_text": "line4_inserted" }
            ]
        }),
    );
    assert!(!err);
    assert_eq!(res["edits_applied"], 2);
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        "line1\nline2_a\nline2_b\nline3\nline4\nline4_inserted\nline5\n"
    );

    let change_id = {
        let gw = gateway.lock().unwrap();
        assert_eq!(gw.changes.len(), 1);
        gw.changes[0].id.clone()
    };
    gateway.lock().unwrap().revert_change(&change_id).unwrap();
    assert_eq!(fs::read_to_string(root.join("notes.txt")).unwrap(), original);
}

#[cfg(windows)]
#[test]
fn preset_execution_keeps_gateway_available_and_cancels_on_workspace_switch() {
    let (_temp, root) = temp_workspace();
    let (_next_temp, next_root) = temp_workspace();
    let mut gateway = Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::AutoRead,
        true,
    );
    gateway.set_workspace_root(root);
    let python = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("runtime/python/python.exe");
    gateway.set_presets(vec![PresetCommand {
        name: "long-test".into(),
        command: python.to_string_lossy().into_owned(),
        args: vec!["-c".into(), "import time; time.sleep(30)".into()],
        description: String::new(),
    }]);
    let gateway = Mutex::new(gateway);
    let auth = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &auth, base);
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}).to_string();
    let (headers, _) = send_http(
        "127.0.0.1:0".parse().unwrap(),
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{init}",
            init.len()
        ),
        &gateway,
        &auth,
        Some(base),
    );
    let session = headers.lines()
        .find_map(|line| line.strip_prefix("Mcp-Session-Id: "))
        .unwrap().trim();
    let stopping = AtomicBool::new(false);
    let (started, wait_started) = std::sync::mpsc::channel();
    let (advance, wait_advance) = std::sync::mpsc::channel();
    let body = json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "run_preset", "arguments": {"name": "long-test"}}
    })
    .to_string();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nMcp-Session-Id: {session}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    );

    thread::scope(|scope| {
        let gateway_ref = &gateway;
        let worker = scope.spawn(move || {
            send_http_with_control(
                &request,
                gateway_ref,
                &auth,
                Some(base),
                None,
                &|message| {
                    if message.starts_with("执行预设命令:") {
                        started.send(()).unwrap();
                        wait_advance.recv_timeout(Duration::from_secs(3)).unwrap();
                    }
                },
                &stopping,
            )
        });
        wait_started.recv_timeout(Duration::from_secs(3)).unwrap();
        let mut live_gateway = gateway.try_lock().expect("preset held the gateway lock");
        live_gateway.set_workspace(FilesystemService::active_workspace(&next_root).unwrap());
        live_gateway.set_workspace_root(next_root);
        drop(live_gateway);
        advance.send(()).unwrap();
        let (head, body) = worker.join().unwrap();
        assert!(head.starts_with("HTTP/1.1 200"));
        let response: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(response["result"]["isError"], true);
        assert!(
            response["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("cancelled before execution")
        );
    });
}

#[test]
fn allowlisted_run_preset_executes_without_shell_and_validates_definitions() {
    assert!(
        validate_presets(vec![PresetCommand {
            name: "bad".into(),
            command: "echo && calc".into(),
            args: vec![],
            description: String::new(),
        }])
        .is_err()
    );

    let (_temp, root) = temp_workspace();
    let mut gw = Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::AutoRead,
        true,
    );
    gw.set_workspace_root(root.clone());
    #[cfg(windows)]
    let preset = PresetCommand {
        name: "echo-ok".into(),
        command: "cmd".into(),
        args: vec!["/C".into(), "echo".into(), "preset-ok".into()],
        description: "Echo test".into(),
    };
    #[cfg(not(windows))]
    let preset = PresetCommand {
        name: "echo-ok".into(),
        command: "sh".into(),
        args: vec!["-c".into(), "echo preset-ok".into()],
        description: "Echo test".into(),
    };
    gw.set_presets(validate_presets(vec![preset]).unwrap());

    let gateway = Mutex::new(gw);
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    let list = init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"run_preset"));
    assert!(names.contains(&"read_files"));
    assert!(names.contains(&"file_outline"));

    let res = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({ "name": "run_preset", "arguments": { "name": "echo-ok" } }),
    )["result"]
        .clone();
    assert!(!res["isError"].as_bool().unwrap_or(false));
    let payload: Value = serde_json::from_str(res["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["success"], true);
    assert!(payload["stdout"].as_str().unwrap().contains("preset-ok"));

    let bad_res = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({ "name": "run_preset", "arguments": { "name": "not-configured" } }),
    )["result"]
        .clone();
    assert_eq!(bad_res["isError"], true);
}

#[test]
fn enhanced_search_find_trailing_ws_edit_delete_move_and_readonly_git_work() {
    let (_temp, root) = temp_workspace();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/app.rs"),
        "fn alpha() {   \n    let target = 1;\n    let after = 2;\n}\n",
    )
    .unwrap();
    fs::write(root.join("README.md"), "target mentioned in docs\n").unwrap();

    let mut gw = Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    );
    gw.set_workspace_root(root.clone());
    let gateway = Mutex::new(gw);
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    let call = |name: &str, args: Value| {
        let res = init_session_and_call(
            &gateway,
            &auth,
            &token,
            base,
            "tools/call",
            json!({ "name": name, "arguments": args }),
        )["result"]
            .clone();
        let text = res["content"][0]["text"].as_str().unwrap();
        (
            res["isError"].as_bool().unwrap_or(false),
            serde_json::from_str::<Value>(text).unwrap(),
        )
    };

    // 1. search_files with file_pattern + context_lines + files_only
    let (err, s1) = call(
        "search_files",
        json!({ "query": "target", "file_pattern": "*.rs", "context_lines": 1 }),
    );
    assert!(!err);
    let m1 = s1["matches"].as_array().unwrap();
    assert_eq!(m1.len(), 1);
    assert_eq!(m1[0]["path"], "src/app.rs");
    assert_eq!(m1[0]["before"].as_array().unwrap().len(), 1);
    assert_eq!(m1[0]["after"].as_array().unwrap().len(), 1);

    let (err, s2) = call("search_files", json!({ "query": "target", "files_only": true }));
    assert!(!err);
    assert_eq!(s2["matches"].as_array().unwrap().len(), 2);

    // 2. find_files glob matching
    let (err, f1) = call("find_files", json!({ "pattern": "*.rs" }));
    assert!(!err);
    assert_eq!(f1["files"][0]["path"], "src/app.rs");

    // 3. Trailing-whitespace-insensitive edit_file match
    let (err, _) = call(
        "edit_file",
        json!({
            "path": "src/app.rs",
            "old_text": "fn alpha() {\n    let target = 1;",
            "new_text": "fn alpha() {\n    let target = 42;"
        }),
    );
    assert!(!err);
    assert!(fs::read_to_string(root.join("src/app.rs"))
        .unwrap()
        .contains("target = 42"));

    // 4. move_file + delete_file with 1-click Undo restore
    let (err, _) = call(
        "move_file",
        json!({ "from": "README.md", "to": "docs/README.md" }),
    );
    assert!(!err);
    assert!(!root.join("README.md").exists());
    assert!(root.join("docs/README.md").exists());

    let (err, _) = call("delete_file", json!({ "path": "docs/README.md" }));
    assert!(!err);
    assert!(!root.join("docs/README.md").exists());
    let del_change_id = gateway.lock().unwrap().changes[0].id.clone();
    gateway.lock().unwrap().revert_change(&del_change_id).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("docs/README.md")).unwrap(),
        "target mentioned in docs\n"
    );

    // 5. Read-only git tools (when git is available in PATH)
    if std::process::Command::new("git")
        .args(["init"])
        .current_dir(&root)
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let _ = std::process::Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(&root)
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(&root)
            .output();
        let _ = std::process::Command::new("git")
            .args(["add", "."])
            .current_dir(&root)
            .output();
        let _ = std::process::Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(&root)
            .output();
        fs::write(root.join("docs/README.md"), "updated docs\n").unwrap();

        let (err, st) = call("git_status", json!({}));
        assert!(!err);
        assert_eq!(st["success"], true);
        assert!(st["output"].as_str().unwrap().contains("docs/README.md"));

        let (err, df) = call("git_diff", json!({}));
        assert!(!err);
        assert_eq!(df["success"], true);
        assert!(df["diff"].as_str().unwrap().contains("+updated docs"));

        let (err, lg) = call("git_log", json!({ "limit": 5 }));
        assert!(!err);
        assert_eq!(lg["success"], true);
        assert!(lg["log"].as_str().unwrap().contains("init"));
    }
}

#[test]
fn push_log_coalesces_consecutive_session_creation_entries() {
    let logs = Mutex::new(VecDeque::with_capacity(MAX_LOG_ENTRIES));
    push_log(&logs, "建立新的 MCP 会话");
    push_log(&logs, "建立新的 MCP 会话");
    push_log(&logs, "建立新的 MCP 会话");
    push_log(&logs, "MCP 工具调用: list_workspace_files");
    push_log(&logs, "建立新的 MCP 会话");

    let entries: Vec<String> = logs
        .lock()
        .unwrap()
        .iter()
        .map(|e| e.message.clone())
        .collect();
    assert_eq!(
        entries,
        vec![
            "建立新的 MCP 会话 (×3)",
            "MCP 工具调用: list_workspace_files",
            "建立新的 MCP 会话",
        ]
    );
}
