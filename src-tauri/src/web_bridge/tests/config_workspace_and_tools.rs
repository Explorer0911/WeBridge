use super::*;

#[test]
fn saved_config_round_trips_auto_start_and_preferred_port() {
    let (temp, _) = temp_workspace();
    let cfg_path = temp.0.join(CONFIG_FILE_NAME);
    let mut cfg = SavedWebBridgeConfig::default();
    cfg.presets = vec![PresetCommand {
            name: "unit-test".into(),
            command: "cargo".into(),
            args: vec!["test".into()],
            description: "Run cargo test".into(),
        }];
    cfg.channel_mut(BridgeChannel::Web).workspace_path = Some(r"D:\work\demo".into());
    cfg.channel_mut(BridgeChannel::Web).autostart = true;
    cfg.channel_mut(BridgeChannel::Web).bind_port = Some(45678);
    write_saved_config(&cfg_path, &cfg).unwrap();
    let loaded = load_saved_config(&cfg_path).unwrap();
    assert!(loaded.channel_config(BridgeChannel::Web).autostart);
    assert_eq!(loaded.channel_config(BridgeChannel::Web).bind_port, Some(45678));
    assert_eq!(loaded.presets.len(), 1);
    assert_eq!(loaded.presets[0].name, "unit-test");
}

#[test]
fn start_options_accept_selected_connection_and_defaults_for_old_settings() {
    use crate::web_bridge::matrix::{ChannelStartOptions, apply_start_options};
    let options: ChannelStartOptions = serde_json::from_value(json!({
        "bind_port": 38457, "extension_origin": "chrome-extension://abcdefghijklmnopabcdefghijklmnop"
    })).unwrap();
    let mut saved = SavedWebBridgeConfig::default();
    let config = apply_start_options(&mut saved, BridgeChannel::Local, &options).unwrap();
    assert_eq!(config.bind_port, Some(38457));
    assert!(saved.remember_folders());
    assert_eq!(saved.channel_config(BridgeChannel::DeepSeek).bind_port, Some(38451));
    assert!(serde_json::from_value::<ChannelStartOptions>(json!({"permission_level":"direct_read_write"})).is_err());

    let old = crate::web_bridge::config_and_state::decode_saved_config(&serde_json::to_vec(&json!({
        "folder": r"D:\work\demo",
        "tunnelMode": "external",
        "recentFolders": [r"D:\work\demo"]
    })).unwrap()).unwrap();
    assert_eq!(old.tunnel_mode, TunnelMode::Tailscale);
    assert!(old.remember_folders());
    assert_eq!(old.global_defaults.recent_folders, [r"D:\work\demo"]);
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
        let mut saved = load_saved_config(&path).unwrap();
        assert_eq!(saved.channel_config(BridgeChannel::Local).workspace_path.as_deref(), Some(r"D:\work\old"));
        assert_eq!(
            Some(saved.channel_config(BridgeChannel::Local).permission_level),
            Some(PermissionLevel::Approval)
        );
        assert_eq!(Some(saved.channel_config(BridgeChannel::Local).autostart), Some(true));
        assert_eq!(saved.channel_config(BridgeChannel::Web).autostart, web_auto_start);

        saved.set_workspace(BridgeChannel::Web, r"D:\work\web");
        saved.set_workspace(BridgeChannel::Local, r"D:\work\studio");
        saved.channel_mut(BridgeChannel::Local).autostart = false;
        saved.channel_mut(BridgeChannel::Local).permission_level = PermissionLevel::AutoRead;
        write_saved_config(&path, &saved).unwrap();
        let saved = load_saved_config(&path).unwrap();
        assert_eq!(saved.channel_config(BridgeChannel::Web).workspace_path.unwrap_or_default(), r"D:\work\web");
        assert_eq!(saved.channel_config(BridgeChannel::Local).workspace_path.as_deref(), Some(r"D:\work\studio"));
        assert_eq!(saved.global_defaults.recent_folders, [r"D:\work\studio", r"D:\work\web"]);
        assert_eq!(saved.channel_config(BridgeChannel::Web).permission_level, PermissionLevel::Approval);
        assert_eq!(
            Some(saved.channel_config(BridgeChannel::Local).permission_level),
            Some(PermissionLevel::AutoRead)
        );
        assert_eq!(saved.channel_config(BridgeChannel::Web).autostart, web_auto_start);
        assert_eq!(Some(saved.channel_config(BridgeChannel::Local).autostart), Some(false));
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
    assert_eq!(cfg.global_defaults.recent_folders.len(), MAX_RECENT_FOLDERS);
    assert!(!cfg.global_defaults.recent_folders.iter().any(|path| path.ends_with("-0")));

    cfg.set_workspace(BridgeChannel::Web, r" d:\work\PROJECT-2 ");
    assert_eq!(cfg.global_defaults.recent_folders[0], r"d:\work\PROJECT-2");
    assert_eq!(
        cfg.global_defaults.recent_folders
            .iter()
            .filter(|path| path.eq_ignore_ascii_case(r"D:\work\project-2"))
            .count(),
        1
    );
    cfg.global_defaults.remember_folders = Some(false);
    let previous = cfg.global_defaults.recent_folders.clone();
    cfg.set_workspace(BridgeChannel::Web, r"D:\work\temporary");
    assert_eq!(cfg.global_defaults.recent_folders, previous);
    assert_eq!(cfg.channel_config(BridgeChannel::Web).workspace_path.unwrap_or_default(), r"D:\work\temporary");

    let current = cfg.channel_config(BridgeChannel::Web).workspace_path.unwrap_or_default().clone();
    record_recent_folder(&mut cfg, &current);
    write_saved_config(&cfg_path, &cfg).unwrap();
    let mut loaded = load_saved_config(&cfg_path).unwrap();
    assert!(!loaded.remember_folders());
    assert_eq!(loaded.global_defaults.recent_folders[0], current);
    remove_recent_folder(&mut loaded, r"d:\WORK\temporary");
    write_saved_config(&cfg_path, &loaded).unwrap();

    let reloaded = load_saved_config(&cfg_path).unwrap();
    assert_eq!(reloaded.channel_config(BridgeChannel::Web).workspace_path.unwrap_or_default(), current);
    assert!(!reloaded.global_defaults.recent_folders.contains(&current));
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


#[test]
fn versioned_channel_config_is_single_source_and_corruption_fails_closed() {
    let (temp, _) = temp_workspace();
    let path = temp.0.join(CONFIG_FILE_NAME);
    let legacy = json!({
        "folder": "web-old", "localFolder": "studio-old", "deepseekFolder": "deepseek-old",
        "localPort": 0, "extensionOrigin": "chrome-extension://abcdefghijklmnopabcdefghijklmnop",
        "autoStart": true, "localAutoStart": false,
        "recentFolders": ["web-old"], "rememberFolders": false,
        "channels": {
            "gemini_web": {"workspace_path":"stale-web-map","enabled":true},
            "gpt_chat": {"workspace_path":"gpt-project","bind_port":38459,"permission_level":"read_only","shell_enabled":true,"shell_auto_approve":true}
        }
    });
    fs::write(&path, legacy.to_string()).unwrap();
    let mut cfg = load_saved_config(&path).unwrap();
    assert_eq!(cfg.channel_config(BridgeChannel::Web).workspace_path.as_deref(), Some("web-old"));
    assert!(cfg.channel_config(BridgeChannel::Web).enabled);
    assert_eq!(cfg.channel_config(BridgeChannel::Local).bind_port, Some(0));
    assert_eq!(cfg.channel_config(BridgeChannel::Local).extension_origin.as_deref(), Some("chrome-extension://abcdefghijklmnopabcdefghijklmnop"));
    assert!(!cfg.channel_config(BridgeChannel::Local).autostart);
    assert!(!cfg.remember_folders());
    assert!(!cfg.channel_config(BridgeChannel::GptChat).shell_enabled);
    assert!(!cfg.channel_config(BridgeChannel::GptChat).shell_auto_approve);
    cfg.channel_mut(BridgeChannel::DeepSeek).workspace_path = Some("deepseek-new".into());
    write_saved_config(&path, &cfg).unwrap();
    let disk: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(disk["schema_version"], 2);
    assert_eq!(disk["channels"].as_object().unwrap().len(), 4);
    for key in ["folder","localFolder","deepseekFolder","permissionLevel","autoStart","recentFolders","rememberFolders","extensionOrigin"] {
        assert!(disk.get(key).is_none(), "duplicate field: {key}");
    }
    let reopened = crate::web_bridge::config_and_state::decode_saved_config(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(reopened.channel_config(BridgeChannel::DeepSeek).workspace_path.as_deref(), Some("deepseek-new"));
    assert_eq!(reopened.channel_config(BridgeChannel::GptChat).bind_port, Some(38459));
    let invalid = b"{not-json";
    fs::write(&path, invalid).unwrap();
    assert!(load_saved_config(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), invalid);
    fs::write(&path, br#"{"schema_version":999}"#).unwrap();
    assert!(load_saved_config(&path).is_err());
}

#[test]
fn channel_config_migration_preserves_map_only_config_and_global_defaults() {
    let legacy = json!({
        "channels": {
            "google_studio": {"workspace_path": null, "follow_global_workspace": true, "bind_port": 0, "permission_level": "approval", "shell_enabled": false},
            "gpt_chat": {"workspace_path": "gpt", "bind_port": 38453, "permission_level": "direct_read_write", "shell_enabled": true, "shell_auto_approve": true}
        },
        "global_defaults": {"workspace_path":"global","recent_folders":["global"],"remember_folders":false}
    });
    let cfg = crate::web_bridge::config_and_state::decode_saved_config(&serde_json::to_vec(&legacy).unwrap()).unwrap();
    let studio = cfg.channel_config(BridgeChannel::Local);
    assert!(studio.follow_global_workspace);
    assert!(studio.workspace_path.is_none());
    assert_eq!(studio.effective_workspace(&cfg.global_defaults).as_deref(), Some("global"));
    assert_eq!(studio.bind_port, Some(0));
    assert_eq!(studio.permission_level, PermissionLevel::Approval);
    assert!(!cfg.remember_folders());
    assert_eq!(cfg.global_defaults.recent_folders, ["global"]);
    assert!(cfg.channel_config(BridgeChannel::GptChat).shell_auto_approve);
    assert_eq!(cfg.channel_config(BridgeChannel::DeepSeek).bind_port, Some(38451));
}


#[cfg(windows)]
#[test]
#[ignore = "D5 opt-in read-only migration of the user's existing WeBridge configuration"]
fn d5_existing_config_migration_roundtrip() {
    let source = std::env::var_os("WEBRIDGE_D5_CONFIG").map(PathBuf::from)
        .expect("explicit existing WeBridge configuration path required");
    let original = fs::read(&source).expect("existing config unreadable");
    let raw: Value = serde_json::from_slice(&original).expect("existing config is not JSON");
    let saved = match decode_saved_config(&original) {
        Ok(config) => config,
        Err(_) => panic!("existing config rejected by production decoder (details withheld)"),
    };
    let (temp, _) = temp_workspace();
    let target = temp.0.join(CONFIG_FILE_NAME);
    write_saved_config(&target, &saved).expect("temporary migration write failed");
    let persisted = fs::read(&target).expect("temporary config unreadable");
    let parsed: Value = serde_json::from_slice(&persisted).unwrap();
    assert_eq!(parsed["schema_version"], 2);
    let loaded = load_saved_config(&target).expect("canonical reread failed");
    assert!(serde_json::to_value(&saved).unwrap() == serde_json::to_value(&loaded).unwrap(),
        "canonical roundtrip mismatch");
    let mut rows = Vec::new();
    for id in BridgeChannel::ALL {
        let c = loaded.channel_config(id);
        let key = serde_json::to_value(id).unwrap();
        let old = &raw["channels"][key.as_str().unwrap()];
        let workspace = c.effective_workspace(&loaded.global_defaults);
        let changes: Vec<_> = ["enabled", "autostart", "bind_port", "workspace_path", "follow_global_workspace",
            "permission_level", "shell_enabled", "shell_auto_approve", "extension_origin", "tunnel_id"]
            .into_iter().filter(|field| old.get(field).is_some() && old[*field] != parsed["channels"][key.as_str().unwrap()][*field]).collect();
        rows.push(json!({"channel":key, "enabled":c.enabled, "autostart":c.autostart, "port":c.bind_port,
            "workspace_exists":workspace.as_ref().is_some_and(|p|Path::new(p).is_dir()),
            "extension_origin_set":c.extension_origin.is_some(), "tunnel_id_set":c.tunnel_id.is_some(),
            "changed_fields_relative_to_legacy_map":changes}));
    }
    assert!(fs::read(&source).unwrap() == original, "source changed during audit");
    println!("D5_CONFIG={}",json!({"legacy_schema":raw.get("schema_version"), "canonical_schema":2,
        "roundtrip_equal":true,"source_unchanged":true,"channels":rows,
        "tunnel_mode":loaded.tunnel_mode,"tailscale_engine":loaded.tailscale_engine,"preset_count":loaded.presets.len()}));
}

#[test]
fn mcp_tool_annotations_are_explicit_and_classify_readonly_and_reversible_tools() {
    use std::collections::BTreeMap;

    let (_temp, root) = temp_workspace();
    let gw = Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    );
    let gateway = Arc::new(Mutex::new(gw));
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    let preset = PresetCommand {
        name: "unit-check".into(),
        command: "cargo".into(),
        args: vec!["--version".into()],
        description: "Check cargo".into(),
    };

    for perm in [
        PermissionLevel::ReadOnly,
        PermissionLevel::Approval,
        PermissionLevel::AutoRead,
        PermissionLevel::DirectReadWrite,
    ] {
        for shell_auto in [false, true] {
            for with_preset in [false, true] {
                {
                    let mut g = gateway.lock().unwrap();
                    g.set_permission(perm);
                    g.set_shell_enabled(perm != PermissionLevel::ReadOnly);
                    g.set_shell_auto_approve(shell_auto);
                    g.set_presets(if with_preset { vec![preset.clone()] } else { vec![] });
                }
                let res = init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
                let tools = res["result"]["tools"].as_array().unwrap();
                for tool in tools {
                    let name = tool["name"].as_str().unwrap();
                    let ann = &tool["annotations"];
                    let ro = ann["readOnlyHint"]
                        .as_bool()
                        .unwrap_or_else(|| panic!("{name} missing readOnlyHint"));
                    let dest = ann["destructiveHint"]
                        .as_bool()
                        .unwrap_or_else(|| panic!("{name} missing destructiveHint"));
                    assert_eq!(
                        ann["openWorldHint"].as_bool(),
                        Some(false),
                        "{name} expected openWorldHint=false"
                    );
                    if ro {
                        assert!(!dest, "read-only tool {name} must declare destructiveHint=false");
                    }
                }
            }
        }
    }

    // Verify exact 11-tool catalog exposed in DirectReadWrite + shell_auto_approve + no presets.
    {
        let mut g = gateway.lock().unwrap();
        g.set_permission(PermissionLevel::DirectReadWrite);
        g.set_shell_enabled(true);
        g.set_shell_auto_approve(true);
        g.set_presets(vec![]);
    }
    let res = init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
    let by_name: BTreeMap<String, Value> = res["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["name"].as_str().unwrap().to_owned(), t["annotations"].clone()))
        .collect();
    assert_eq!(by_name.len(), 11);

    for name in ["read_file", "list_preset_tasks", "get_preset_task", "read_preset_output"] {
        assert_eq!(by_name[name]["readOnlyHint"], true, "{name} readOnlyHint");
        assert_eq!(by_name[name]["destructiveHint"], false, "{name} destructiveHint");
    }
    for name in ["write_file", "edit_file", "move_file"] {
        assert_eq!(by_name[name]["readOnlyHint"], false, "{name} readOnlyHint");
        assert_eq!(by_name[name]["destructiveHint"], false, "{name} destructiveHint");
    }
    for name in ["delete_file", "start_powershell_task", "run_powershell", "cancel_preset_task"] {
        assert_eq!(by_name[name]["readOnlyHint"], false, "{name} readOnlyHint");
        assert_eq!(by_name[name]["destructiveHint"], true, "{name} destructiveHint");
    }
}
