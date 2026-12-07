use super::*;

#[test]
fn powershell_tool_approval_flow_skips_batch_approve_and_executes_off_lock() {
    let (_temp, root) = temp_workspace();
    let mut gw = Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    );
    gw.set_workspace_root(root.clone());
    let gateway = Arc::new(Mutex::new(gw));
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    // Even in DirectReadWrite, run_powershell defaults to approval mode and exposes check_file_request.
    let list_res =
        init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
    let names: Vec<String> = list_res["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&"run_powershell".to_owned()));
    assert!(names.contains(&"check_file_request".to_owned()));

    // Enqueue a command that gets rejected.
    let rej_res = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({ "name": "run_powershell", "arguments": { "command": "Write-Output 'never'" } }),
    );
    let rej_payload: Value =
        serde_json::from_str(rej_res["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap();
    assert_eq!(rej_payload["state"], "pending");
    let rej_id = rej_payload["request_id"].as_str().unwrap().to_owned();

    // Batch approve ("全部批准") must NOT execute shell commands.
    assert_eq!(gateway.lock().unwrap().review_all(true), 0);
    assert!(gateway
        .lock()
        .unwrap()
        .tickets
        .get(&rej_id)
        .unwrap()
        .result
        .is_none());

    assert!(matches!(
        gateway.lock().unwrap().review_ticket(&rej_id, false),
        Ok(gateway::ReviewOutcome::Immediate("已拒绝"))
    ));
    let checked_rej = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({ "name": "check_file_request", "arguments": { "request_id": rej_id } }),
    );
    let checked_rej_json: Value =
        serde_json::from_str(checked_rej["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap();
    assert_eq!(checked_rej_json["state"], "rejected");

    // Enqueue a command, approve it, observe "running" while off-lock, then execute and check completion.
    let ok_res = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({ "name": "run_powershell", "arguments": { "command": "Write-Output 'approved-ok'" } }),
    );
    let ok_payload: Value =
        serde_json::from_str(ok_res["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap();
    let ok_id = ok_payload["request_id"].as_str().unwrap().to_owned();
    let job = match gateway.lock().unwrap().review_ticket(&ok_id, true).unwrap() {
        gateway::ReviewOutcome::RunShell(job) => job,
        _ => panic!("expected ReviewOutcome::RunShell"),
    };

    let running_check = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({ "name": "check_file_request", "arguments": { "request_id": ok_id } }),
    );
    let running_json: Value = serde_json::from_str(
        running_check["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(running_json["state"], "running");

    let stopping = AtomicBool::new(false);
    gateway::run_approved_shell(&gateway, job, &stopping, &|_, _| {});

    let done_check = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({ "name": "check_file_request", "arguments": { "request_id": ok_id } }),
    );
    let done_json: Value =
        serde_json::from_str(done_check["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap();
    assert_eq!(done_json["state"], "completed");
    assert_eq!(done_json["success"], true);
    assert_eq!(done_json["exit_code"], 0);
    assert!(done_json["stdout"]
        .as_str()
        .unwrap()
        .contains("approved-ok"));

    // Enabling direct execution drops check_file_request and the 8 overlapping read-only
    // discovery tools in DirectReadWrite mode while keeping core file tools and legacy call compatibility.
    const OVERLAPPING_READONLY: [&str; 8] = [
        "list_workspace_files",
        "read_files",
        "file_outline",
        "search_files",
        "find_files",
        "git_status",
        "git_diff",
        "git_log",
    ];
    for tool in OVERLAPPING_READONLY {
        assert!(names.contains(&tool.to_owned()), "expected {tool} when shell approval is required");
    }

    gateway.lock().unwrap().set_shell_auto_approve(true);
    let list_direct =
        init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
    let direct_names: Vec<String> = list_direct["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for kept in ["read_file", "write_file", "edit_file", "delete_file", "move_file", "run_powershell"] {
        assert!(direct_names.contains(&kept.to_owned()), "expected {kept} to stay exposed");
    }
    assert!(!direct_names.contains(&"check_file_request".to_owned()));
    for hidden in OVERLAPPING_READONLY {
        assert!(!direct_names.contains(&hidden.to_owned()), "expected {hidden} to be hidden");
    }

    // Legacy sessions that have not refreshed tools/list can still invoke hidden read-only tools.
    let legacy_list_call = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({ "name": "list_workspace_files", "arguments": {} }),
    );
    assert!(!legacy_list_call["result"]["isError"].as_bool().unwrap_or(false));

    // Downgrading to AutoRead restores the overlapping read-only tools and keeps writes under approval.
    gateway.lock().unwrap().set_permission(PermissionLevel::AutoRead);
    let list_autoread =
        init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
    let autoread_names: Vec<String> = list_autoread["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for kept in ["read_file", "request_file_create", "request_file_replace", "check_file_request", "run_powershell"] {
        assert!(autoread_names.contains(&kept.to_owned()), "expected {kept} in AutoRead");
    }
    for tool in OVERLAPPING_READONLY {
        assert!(autoread_names.contains(&tool.to_owned()), "expected {tool} in AutoRead");
    }

    // Approval keeps workspace listing and the file approval tools.
    gateway.lock().unwrap().set_permission(PermissionLevel::Approval);
    let list_approval =
        init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
    let approval_names: Vec<String> = list_approval["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(approval_names.contains(&"list_workspace_files".to_owned()));
    for kept in ["request_file_read", "request_file_create", "request_file_replace", "check_file_request", "run_powershell"] {
        assert!(approval_names.contains(&kept.to_owned()), "expected {kept} in Approval");
    }

    // Disabling direct PowerShell restores all 8 read-only tools.
    gateway.lock().unwrap().set_permission(PermissionLevel::DirectReadWrite);
    gateway.lock().unwrap().set_shell_auto_approve(false);
    let list_restored =
        init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
    let restored_names: Vec<String> = list_restored["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for tool in OVERLAPPING_READONLY {
        assert!(restored_names.contains(&tool.to_owned()), "expected {tool} restored");
    }
}

#[test]
fn powershell_direct_mode_executes_utf8_clips_output_validates_cwd_and_isolates_channels() {
    let (_temp, root) = temp_workspace();
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::create_dir_all(root.join(".git")).unwrap();

    let mut gw = Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    );
    gw.set_workspace_root(root.clone());
    gw.set_shell_auto_approve(true);
    let gateway = Mutex::new(gw);
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    // 1. UTF-8 output + explicit relative subdirectory cwd
    let res = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({
            "name": "run_powershell",
            "arguments": {
                "command": "Write-Output ('中文正常-' + (Split-Path -Leaf (Get-Location)))",
                "cwd": "sub"
            }
        }),
    );
    assert!(!res["result"]["isError"].as_bool().unwrap_or(false));
    let payload: Value =
        serde_json::from_str(res["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["success"], true);
    assert_eq!(payload["cwd"], "sub");
    assert!(payload["stdout"]
        .as_str()
        .unwrap()
        .contains("中文正常-sub"));

    // 2. Reject escaping / hidden / nonexistent cwd
    for bad_cwd in ["../outside", "C:\\Windows", ".git", "does-not-exist"] {
        let err_res = init_session_and_call(
            &gateway,
            &auth,
            &token,
            base,
            "tools/call",
            json!({
                "name": "run_powershell",
                "arguments": { "command": "Write-Output ok", "cwd": bad_cwd }
            }),
        );
        assert_eq!(err_res["result"]["isError"], true, "cwd {bad_cwd} must fail");
    }

    // 3. ANSI stripping + 12 KiB head/tail output clipping
    let clip_res = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({
            "name": "run_powershell",
            "arguments": {
                "command": "$e=[char]27; Write-Output ($e + '[32mHEAD' + $e + '[0m'); 1..1500 | ForEach-Object { Write-Output ('LINE_' + $_ + '_' + ('x'*20)) }; Write-Output 'TAIL_END'"
            }
        }),
    );
    let clip_json: Value =
        serde_json::from_str(clip_res["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap();
    assert_eq!(clip_json["success"], true);
    assert_eq!(clip_json["truncated"], true);
    let out = clip_json["stdout"].as_str().unwrap();
    assert!(!out.contains("\x1b["));
    assert!(out.contains("HEAD"));
    assert!(out.contains("... [truncated"));
    assert!(out.contains("TAIL_END"));

    // 4. Config persistence defaults & keeps Web vs AI Studio shell_auto_approve independent
    let mut cfg: SavedWebBridgeConfig = serde_json::from_str("{}").unwrap();
    cfg.migrate();
    assert!(!cfg.shell_auto_approve);
    assert_eq!(cfg.local_shell_auto_approve, Some(false));
    cfg.local_shell_auto_approve = Some(true);
    let round_trip: SavedWebBridgeConfig =
        serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
    assert!(!round_trip.shell_auto_approve);
    assert_eq!(round_trip.local_shell_auto_approve, Some(true));
}

#[test]
fn shell_policy_config_migrates_and_round_trips_through_startup() {
    let mut legacy: SavedWebBridgeConfig = serde_json::from_value(json!({
        "permissionLevel": "directReadWrite",
        "shellAutoApprove": true
    })).unwrap();
    legacy.migrate();
    assert!(legacy.shell_enabled);
    assert_eq!(legacy.local_shell_enabled, Some(true));
    assert_eq!(legacy.deepseek_shell_enabled, Some(true));
    assert!(legacy.shell_auto_approve);
    assert_eq!(legacy.local_shell_auto_approve, Some(false));
    assert_eq!(legacy.deepseek_shell_auto_approve, Some(false));

    legacy.local_shell_enabled = Some(false);
    legacy.local_shell_auto_approve = Some(true);
    legacy.deepseek_permission_level = Some(PermissionLevel::AutoRead);
    legacy.deepseek_shell_auto_approve = Some(true);
    let (temp, _) = temp_workspace();
    let path = temp.0.join(CONFIG_FILE_NAME);
    write_saved_config(&path, &legacy).unwrap();
    let saved = load_saved_config(&path);
    assert!(saved.shell_auto_approve);
    assert_eq!(saved.local_shell_auto_approve, Some(false));
    assert_eq!(saved.deepseek_shell_auto_approve, Some(false));
    let startup = StartConfig::from_saved(&saved);
    assert_eq!(startup.shell_enabled, Some(true));
    assert_eq!(startup.local_shell_enabled, Some(false));
    assert_eq!(startup.deepseek_shell_enabled, Some(true));
    let old_client: StartConfig = serde_json::from_value(json!({"folder": "example"})).unwrap();
    assert_eq!(old_client.local_shell_enabled, None);
}

#[test]
fn disabling_shell_rejects_pending_requests_and_requires_explicit_reapproval() {
    let (_temp, root) = temp_workspace();
    let gateway = Mutex::new(Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    ));
    let auth = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    gateway.lock().unwrap().set_workspace_root(root);
    let token = mint_test_token(&gateway, &auth, base);
    let request = || init_session_and_call(
        &gateway, &auth, &token, base, "tools/call",
        json!({"name":"run_powershell","arguments":{"command":"Write-Output 'pending'"}}),
    );
    let pending = request();
    let payload: Value = serde_json::from_str(
        pending["result"]["content"][0]["text"].as_str().unwrap(),
    ).unwrap();
    let id = payload["request_id"].as_str().unwrap();
    {
        let mut gateway = gateway.lock().unwrap();
        gateway.set_shell_auto_approve(true);
        assert!(gateway.shell_auto_approve);
        gateway.set_shell_enabled(false);
        gateway.set_shell_auto_approve(true);
        assert!(!gateway.shell_auto_approve);
        assert!(gateway.review_ticket(id, true).is_err());
        assert_eq!(gateway.tickets[id].result.as_ref().unwrap()["state"], "rejected");
    }

    let listed = init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().all(|tool| tool["name"] != "run_powershell"));
    assert!(tools.iter().any(|tool| tool["name"] == "read_file"));
    let denied = request();
    assert_eq!(denied["result"]["isError"], true);
    assert!(denied["result"]["content"][0]["text"].as_str().unwrap().contains("Shell execution is disabled"));

    let mut gateway = gateway.lock().unwrap();
    gateway.set_shell_enabled(true);
    assert!(!gateway.shell_auto_approve);
    gateway.set_shell_auto_approve(true);
    for permission in [PermissionLevel::Approval, PermissionLevel::AutoRead] {
        gateway.set_permission(permission);
        assert!(!gateway.shell_auto_approve);
        gateway.set_shell_auto_approve(true);
        assert!(!gateway.shell_auto_approve);
        gateway.set_permission(PermissionLevel::DirectReadWrite);
        assert!(!gateway.shell_auto_approve);
        gateway.set_shell_auto_approve(true);
    }
}

#[test]
fn startup_autostart_respects_web_without_auto_starting_local_ai_studio() {
    let (_temp, root) = temp_workspace();
    let cfg_path = root.join(CONFIG_FILE_NAME);
    let mut saved = SavedWebBridgeConfig::default();
    saved.set_workspace(BridgeChannel::Web, root.to_str().unwrap());
    saved.set_workspace(BridgeChannel::Local, root.to_str().unwrap());
    saved.auto_start = true;
    saved.local_auto_start = Some(false);
    write_saved_config(&cfg_path, &saved).unwrap();

    let reloaded = load_saved_config(&cfg_path);
    assert!(reloaded.auto_start);
    assert_eq!(reloaded.local_auto_start, Some(false));
}

#[test]
fn powershell_utf8_defaults_compact_payload_instructions_and_independent_concurrency() {
    let (_temp, root) = temp_workspace();
    fs::write(root.join("cn.txt"), "第一行：中文UTF8读取正常\n第二行：测试\n").unwrap();

    let mut gw = Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    );
    gw.set_workspace_root(root.clone());
    gw.set_shell_auto_approve(true);
    let gateway = Mutex::new(gw);
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    // 1. Initialize instructions reflect direct PowerShell guidance.
    let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
    let init_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-11-25" }
    })
    .to_string();
    let (_, init_reply_body) = send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: demo.trycloudflare.com\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{init_body}",
            init_body.len()
        ),
        &gateway,
        &auth,
        Some(base),
    );
    let init_json: Value = serde_json::from_str(&init_reply_body).unwrap();
    let instructions = init_json["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("Direct"), "instructions={instructions}");
    assert!(instructions.contains("1-click Undo"), "instructions={instructions}");

    // 2. Holding preset_slot (e.g. an active preset task) must NOT block run_powershell.
    let preset_slot = Arc::clone(&gateway.lock().unwrap().preset_slot);
    let _preset_guard = preset_slot.lock().unwrap();

    // 3. Get-Content reads UTF-8 Chinese without explicit -Encoding, Write-Host has no CLIXML stderr,
    //    and compact JSON omits empty stderr + false timed_out/cancelled/truncated flags.
    let res = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({
            "name": "run_powershell",
            "arguments": {
                "command": "Write-Host \"标题:正常\"; (Get-Content cn.txt | Select-Object -First 1)"
            }
        }),
    );
    assert!(!res["result"]["isError"].as_bool().unwrap_or(false));
    let payload: Value =
        serde_json::from_str(res["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["success"], true);
    let stdout = payload["stdout"].as_str().unwrap();
    assert!(stdout.contains("标题:正常"), "stdout={stdout:?}");
    assert!(stdout.contains("第一行：中文UTF8读取正常"), "stdout={stdout:?}");
    assert!(payload.get("stderr").is_none(), "empty stderr should be omitted: {payload}");
    assert!(payload.get("timed_out").is_none(), "false timed_out should be omitted");
    assert!(payload.get("cancelled").is_none(), "false cancelled should be omitted");
    assert!(payload.get("truncated").is_none(), "false truncated should be omitted");

    // 4. Non-empty stderr is included and clean (no CLIXML noise).
    let err_res = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({
            "name": "run_powershell",
            "arguments": {
                "command": "[Console]::Error.WriteLine('err-中文信息'); exit 2"
            }
        }),
    );
    let err_payload: Value =
        serde_json::from_str(err_res["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(err_payload["success"], false);
    assert_eq!(err_payload["exit_code"], 2);
    let stderr = err_payload["stderr"].as_str().unwrap();
    assert!(stderr.contains("err-中文信息"), "stderr={stderr:?}");
    assert!(!stderr.contains("CLIXML"), "stderr={stderr:?}");
}

#[test]
fn large_file_slice_read_edit_and_compact_schema_budget() {
    let (_temp, root) = temp_workspace();
    // ~320 KiB file: exceeds 256 KiB full-read limit, fits in 512 KiB edit & 2 MiB slice limits.
    let line_text = "x".repeat(95);
    let mut big = String::with_capacity(330 * 1024);
    for i in 1..=3200 {
        big.push_str(&format!("L{i:04}:{line_text}\n"));
    }
    assert!(big.len() > LIMIT && big.len() < 512 * 1024);
    fs::write(root.join("big.txt"), &big).unwrap();
    // >2 MiB file: rejected even when sliced.
    fs::write(root.join("huge.txt"), vec![b'a'; 2 * 1024 * 1024 + 16]).unwrap();

    let mut gw = Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    );
    gw.set_workspace_root(root.clone());
    gw.set_shell_auto_approve(true);
    let gateway = Mutex::new(gw);
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    // 1. Compact tools/list schema in DirectReadWrite + shellAutoApprove stays under 3.6 KiB.
    let list_res =
        init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
    let schema_bytes = serde_json::to_string(&list_res["result"]).unwrap().len();
    assert!(
        schema_bytes < 3600,
        "expected compact schema < 3600 bytes, got {schema_bytes}"
    );

    // 2. Un-sliced read_file on >256 KiB file fails with slice hint.
    let full_err = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({ "name": "read_file", "arguments": { "path": "big.txt" } }),
    );
    assert_eq!(full_err["result"]["isError"], true);
    assert!(full_err["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("start_line/end_line"));

    // 3. Sliced read_file on ~320 KiB file succeeds.
    let slice_ok = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({
            "name": "read_file",
            "arguments": { "path": "big.txt", "start_line": 2500, "end_line": 2502 }
        }),
    );
    assert!(!slice_ok["result"]["isError"].as_bool().unwrap_or(false));
    let slice_payload: Value =
        serde_json::from_str(slice_ok["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap();
    assert_eq!(slice_payload["total_lines"], 3200);
    assert_eq!(slice_payload["start_line"], 2500);
    assert_eq!(slice_payload["end_line"], 2502);
    let content = slice_payload["content"].as_str().unwrap();
    assert!(content.contains("2500|L2500:"));
    assert!(content.contains("2502|L2502:"));

    // 4. edit_file on ~320 KiB file succeeds and supports 1-click Undo.
    let edit_ok = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({
            "name": "edit_file",
            "arguments": {
                "path": "big.txt",
                "start_line": 2501,
                "end_line": 2501,
                "new_text": "L2501:UPDATED"
            }
        }),
    );
    assert!(!edit_ok["result"]["isError"].as_bool().unwrap_or(false));
    assert!(fs::read_to_string(root.join("big.txt"))
        .unwrap()
        .contains("L2501:UPDATED"));
    let change_id = gateway.lock().unwrap().changes.front().unwrap().id.clone();
    gateway.lock().unwrap().revert_change(&change_id).unwrap();
    assert!(!fs::read_to_string(root.join("big.txt"))
        .unwrap()
        .contains("L2501:UPDATED"));

    // 5. File >2 MiB is rejected even with start_line/end_line.
    let huge_err = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({
            "name": "read_file",
            "arguments": { "path": "huge.txt", "start_line": 1, "end_line": 5 }
        }),
    );
    assert_eq!(huge_err["result"]["isError"], true);
    assert!(huge_err["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("2 MiB"));
}

#[test]
fn real_powershell_timeout_cancellation_and_concurrency_cap_enforced() {
    let (_temp, root) = temp_workspace();
    let mut gw = Gateway::new(
        FilesystemService::active_workspace(&root).unwrap(),
        PermissionLevel::DirectReadWrite,
        true,
    );
    gw.set_workspace_root(root.clone());
    gw.set_shell_auto_approve(true);
    let gateway = Arc::new(Mutex::new(gw));
    let builtin = Arc::new(BuiltinOAuth::new());
    let base = "https://demo.trycloudflare.com";
    let token = mint_test_token(&gateway, &builtin, base);
    let auth = Arc::clone(&builtin);

    // 1. Timeout enforces bounded runtime and reports timed_out cleanly.
    let timed_out = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({
            "name": "run_powershell",
            "arguments": { "command": "Start-Sleep -Seconds 10", "timeout_sec": 5 }
        }),
    );
    let to_payload: Value =
        serde_json::from_str(timed_out["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap();
    assert_eq!(to_payload["timed_out"], true);

    // 2. Workspace cancellation aborts queued/running PowerShell commands promptly.
    let cancelled_flag = gateway.lock().unwrap().workspace_cancelled.clone();
    cancelled_flag.store(true, Ordering::Release);
    let cancel_res = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({
            "name": "run_powershell",
            "arguments": { "command": "Write-Output should_not_run" }
        }),
    );
    assert_eq!(cancel_res["result"]["isError"], true);
    cancelled_flag.store(false, Ordering::Release);

    // 3. Concurrency gate allows up to 2 simultaneous commands and rejects the 3rd.
    let slots = gateway.lock().unwrap().shell_slots.clone();
    let _s1 = slots.try_acquire().expect("slot 1");
    let _s2 = slots.try_acquire().expect("slot 2");
    let cap_err = init_session_and_call(
        &gateway,
        &auth,
        &token,
        base,
        "tools/call",
        json!({ "name": "run_powershell", "arguments": { "command": "Write-Output cap" } }),
    );
    assert_eq!(cap_err["result"]["isError"], true);
    assert!(cap_err["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("max 2"));
}
