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

    // 4. Config persistence defaults and channel policy isolation.
    let mut cfg = SavedWebBridgeConfig::default();
    assert!(!cfg.channel_config(BridgeChannel::Web).shell_auto_approve);
    assert!(!cfg.channel_config(BridgeChannel::Local).shell_auto_approve);
    cfg.channel_mut(BridgeChannel::Local).permission_level = PermissionLevel::DirectReadWrite;
    cfg.channel_mut(BridgeChannel::Local).shell_auto_approve = true;
    let round_trip: SavedWebBridgeConfig =
        serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
    assert!(!round_trip.channel_config(BridgeChannel::Web).shell_auto_approve);
    assert!(round_trip.channel_config(BridgeChannel::Local).shell_auto_approve);
}

#[test]
fn shell_policy_config_migrates_and_round_trips_through_startup() {
    let mut legacy = crate::web_bridge::config_and_state::decode_saved_config(&serde_json::to_vec(&json!({
        "permissionLevel": "directReadWrite",
        "shellAutoApprove": true
    })).unwrap()).unwrap();
    assert!(legacy.channel_config(BridgeChannel::Web).shell_enabled);
    assert!(legacy.channel_config(BridgeChannel::Local).shell_enabled);
    assert!(legacy.channel_config(BridgeChannel::DeepSeek).shell_enabled);
    assert!(legacy.channel_config(BridgeChannel::Web).shell_auto_approve);
    assert!(!legacy.channel_config(BridgeChannel::Local).shell_auto_approve);
    assert!(!legacy.channel_config(BridgeChannel::DeepSeek).shell_auto_approve);
    legacy.channel_mut(BridgeChannel::Local).shell_enabled = false;
    legacy.channel_mut(BridgeChannel::Local).shell_auto_approve = true;
    legacy.channel_mut(BridgeChannel::DeepSeek).permission_level = PermissionLevel::AutoRead;
    legacy.channel_mut(BridgeChannel::DeepSeek).shell_auto_approve = true;
    let (temp, _) = temp_workspace();
    let path = temp.0.join(CONFIG_FILE_NAME);
    write_saved_config(&path, &legacy).unwrap();
    let saved = load_saved_config(&path).unwrap();
    assert!(saved.channel_config(BridgeChannel::Web).shell_auto_approve);
    assert!(!saved.channel_config(BridgeChannel::Local).shell_auto_approve);
    assert!(!saved.channel_config(BridgeChannel::DeepSeek).shell_auto_approve);
    use crate::web_bridge::matrix::{ChannelStartOptions, apply_start_options};
    let mut restored = saved.clone();
    for (id, expected) in [(BridgeChannel::Web, true), (BridgeChannel::Local, false), (BridgeChannel::DeepSeek, true)] {
        let startup = apply_start_options(&mut restored, id, &ChannelStartOptions::default()).unwrap();
        assert_eq!(startup.shell_enabled, expected);
    }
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
    saved.channel_mut(BridgeChannel::Web).autostart = true;
    saved.channel_mut(BridgeChannel::Local).autostart = false;
    write_saved_config(&cfg_path, &saved).unwrap();

    let reloaded = load_saved_config(&cfg_path).unwrap();
    assert!(reloaded.channel_config(BridgeChannel::Web).autostart);
    assert_eq!(Some(reloaded.channel_config(BridgeChannel::Local).autostart), Some(false));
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

    // 1. Preserve the core schema budget; separately bound the five async tools.
    let list_res =
        init_session_and_call(&gateway, &auth, &token, base, "tools/list", json!({}));
    let schema_bytes = serde_json::to_string(&list_res["result"]).unwrap().len();
    let async_names=["start_powershell_task","list_preset_tasks","get_preset_task","read_preset_output","cancel_preset_task"];
    let core:Vec<_>=list_res["result"]["tools"].as_array().unwrap().iter()
        .filter(|tool|!async_names.contains(&tool["name"].as_str().unwrap())).collect();
    let core_bytes=serde_json::to_string(&json!({"tools":core})).unwrap().len();
    assert!(core_bytes<3600,"core schema exceeded original budget: {core_bytes}");
    assert!(schema_bytes<5800,"combined schema exceeded E3.2 budget: {schema_bytes}");
    println!("E32_SCHEMA core_bytes={core_bytes} total_bytes={schema_bytes}");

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


#[cfg(windows)]
#[test]
fn e32_powershell_approval_reconnect_archive_and_policy() {
    let (_temp,root)=temp_workspace();
    let (_journal_temp,journal)=temp_workspace();
    fs::create_dir(root.join("sub")).unwrap();
    let make=|| {
        let mut gateway=Gateway::new(FilesystemService::active_workspace(&root).unwrap(),PermissionLevel::DirectReadWrite,true);
        gateway.set_workspace_root(root.clone());
        gateway.configure_task_archive(journal.join("tasks"),"e32-auth".into());
        gateway
    };
    let gateway=Mutex::new(make());
    let auth=Arc::new(BuiltinOAuth::new());
    let base="https://demo.trycloudflare.com";
    let token=mint_test_token(&gateway,&auth,base);
    // Each helper call initializes a fresh authenticated MCP session.
    let rpc=|gateway:&Mutex<Gateway>,name:&str,args:Value| {
        init_session_and_call(gateway,&auth,&token,base,"tools/call",json!({"name":name,"arguments":args}))
    };
    let call=|gateway:&Mutex<Gateway>,name:&str,args:Value| {
        let v=rpc(gateway,name,args);
        assert_eq!(v["result"]["isError"],false,"{v}");
        serde_json::from_str::<Value>(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let catalog=init_session_and_call(&gateway,&auth,&token,base,"tools/list",json!({}));
    for name in ["start_powershell_task","list_preset_tasks","get_preset_task","read_preset_output","cancel_preset_task","run_powershell","check_file_request"] {
        assert!(catalog["result"]["tools"].as_array().unwrap().iter().any(|t|t["name"]==name),"{name} missing without presets");
    }
    let proposal=|key:&str,cmd:&str|json!({"command":cmd,"cwd":"sub","request_key":key,"timeout_sec":7200});
    let cmd="[IO.File]::AppendAllText((Join-Path (Get-Location) 'runs.txt'),\"run`n\"); [Console]::Write('X'*700000); [Console]::Out.Flush(); Start-Sleep -Seconds 1; [Console]::Write('END')";
    let args=proposal("approved-once",cmd);
    let pending=call(&gateway,"start_powershell_task",args.clone());
    let id=pending["task_id"].as_str().unwrap().to_owned();
    assert_eq!(pending["state"],"awaiting_approval");
    assert_eq!(pending["request_id"],id);
    assert_eq!(pending["kind"],"powershell");
    assert_eq!(call(&gateway,"start_powershell_task",args.clone())["task_id"],id);
    assert_eq!(rpc(&gateway,"start_powershell_task",proposal("approved-once","Write-Output different"))["result"]["isError"],true);
    assert_eq!(gateway.lock().unwrap().review_all(true),0);
    thread::sleep(Duration::from_millis(200));
    assert!(!root.join("sub/runs.txt").exists(),"executed before approval");
    gateway.lock().unwrap().set_shell_auto_approve(true);
    // A retry cannot silently turn a pending explicit approval into auto approval.
    assert_eq!(call(&gateway,"start_powershell_task",args.clone())["state"],"awaiting_approval");
    assert!(!root.join("sub/runs.txt").exists());
    assert!(matches!(gateway.lock().unwrap().review_ticket(&id,true),Ok(gateway::ReviewOutcome::Immediate(_))));
    assert!(gateway.lock().unwrap().review_ticket(&id,true).is_err());
    let deadline=std::time::Instant::now()+Duration::from_secs(12);
    let mut live=false;
    loop {
        let state=call(&gateway,"get_preset_task",json!({"task_id":id}));
        if state["stdout"]["total_bytes"].as_u64().unwrap()>=700000 && state["terminal"]==false {
            let page=call(&gateway,"read_preset_output",json!({"task_id":id,"stream":"stdout","offset":0,"limit_bytes":32}));
            assert_eq!(page["output"],"X".repeat(32));assert_eq!(page["lost_bytes"],0);live=true;
        }
        if state["terminal"]==true {
            assert_eq!(state["state"],"succeeded","{state}");
            assert_eq!(state["stdout"]["total_bytes"],700003);
            assert_eq!(state["stdout"]["persisted_complete"],true);
            break;
        }
        assert!(std::time::Instant::now()<deadline,"task did not finish: {state}");
        thread::sleep(Duration::from_millis(50));
    }
    assert!(live);
    assert_eq!(fs::read_to_string(root.join("sub/runs.txt")).unwrap().lines().collect::<Vec<_>>(),vec!["run"]);
    let meta=fs::read_to_string(journal.join("tasks").join(&id).join("task.json")).unwrap();
    assert!(!meta.contains("AppendAllText") && !meta.contains("runs.txt") && !meta.contains(cmd));
    drop(gateway);
    let gateway=Mutex::new(make());
    let recovered=call(&gateway,"start_powershell_task",args);
    assert_eq!(recovered["task_id"],id);assert_eq!(recovered["state"],"succeeded");
    let page=call(&gateway,"read_preset_output",json!({"task_id":id,"stream":"stdout","offset":700000}));
    assert_eq!(page["output"],"END");assert_eq!(page["eof"],true);
    assert_eq!(fs::read_to_string(root.join("sub/runs.txt")).unwrap().lines().count(),1);

    let rejected=proposal("reject-once","[IO.File]::WriteAllText('rejected.txt','never')");
    let rid=call(&gateway,"start_powershell_task",rejected.clone())["task_id"].as_str().unwrap().to_owned();
    gateway.lock().unwrap().review_ticket(&rid,false).unwrap();
    assert_eq!(call(&gateway,"start_powershell_task",rejected)["state"],"rejected");
    assert!(!root.join("sub/rejected.txt").exists());

    let cancelled=proposal("cancel-pending","[IO.File]::WriteAllText('cancelled.txt','never')");
    let cid=call(&gateway,"start_powershell_task",cancelled.clone())["task_id"].as_str().unwrap().to_owned();
    assert_eq!(call(&gateway,"cancel_preset_task",json!({"task_id":cid}))["state"],"cancelled");
    assert!(gateway.lock().unwrap().review_ticket(&cid,true).is_err());
    assert!(!root.join("sub/cancelled.txt").exists());

    let disabled=proposal("disable-pending","[IO.File]::WriteAllText('disabled.txt','never')");
    let did=call(&gateway,"start_powershell_task",disabled.clone())["task_id"].as_str().unwrap().to_owned();
    gateway.lock().unwrap().set_shell_enabled(false);
    assert!(gateway.lock().unwrap().review_ticket(&did,true).is_err());
    assert_eq!(rpc(&gateway,"start_powershell_task",disabled)["result"]["isError"],true);
    assert!(!root.join("sub/disabled.txt").exists());
    gateway.lock().unwrap().set_shell_enabled(true);
    gateway.lock().unwrap().set_shell_auto_approve(true);
    for bad in ["../outside","C:/Windows",".git","missing"] {
        assert_eq!(rpc(&gateway,"start_powershell_task",json!({"command":"Write-Output never","cwd":bad,"request_key":"bad"}))["result"]["isError"],true);
    }
    let direct=proposal("direct-once","[Console]::Write('DIRECT'); Start-Sleep -Seconds 20");
    let direct_id=call(&gateway,"start_powershell_task",direct.clone())["task_id"].as_str().unwrap().to_owned();
    assert_eq!(call(&gateway,"start_powershell_task",direct)["task_id"],direct_id);
    let deadline=std::time::Instant::now()+Duration::from_secs(8);
    loop {
        let page=call(&gateway,"read_preset_output",json!({"task_id":direct_id,"stream":"stdout"}));
        if page["output"]=="DIRECT" {break;}
        assert!(std::time::Instant::now()<deadline,"direct task did not start: {page}");
        thread::sleep(Duration::from_millis(50));
    }
    gateway.lock().unwrap().set_shell_enabled(false);
    let deadline=std::time::Instant::now()+Duration::from_secs(8);
    loop {
        let state=call(&gateway,"get_preset_task",json!({"task_id":direct_id}));
        if state["terminal"]==true {assert_eq!(state["state"],"cancelled");break;}
        assert!(std::time::Instant::now()<deadline,"disable did not cancel active shell");
        thread::sleep(Duration::from_millis(30));
    }
    gateway.lock().unwrap().set_permission(PermissionLevel::ReadOnly);
    assert_eq!(rpc(&gateway,"start_powershell_task",proposal("readonly","Write-Output never"))["result"]["isError"],true);
    assert_eq!(rpc(&gateway,"read_preset_output",json!({"task_id":id,"stream":"stdout"}))["result"]["isError"],true);
}


#[cfg(windows)]
#[test]
fn e5_execution_authority_changes_cancel_real_commands() {
    use std::time::Instant;
    let (_temp,root)=temp_workspace();
    let (_journal_temp,journal)=temp_workspace();
    let mut gw=Gateway::new(FilesystemService::active_workspace(&root).unwrap(),PermissionLevel::DirectReadWrite,true);
    gw.set_workspace_root(root.clone());
    gw.configure_task_archive(journal.join("tasks"),"e5-auth".into());
    gw.set_shell_auto_approve(true);
    let gateway=Arc::new(Mutex::new(gw));
    let auth=Arc::new(BuiltinOAuth::new());
    let base="https://demo.trycloudflare.com";
    let token=mint_test_token(&gateway,&auth,base);
    let call=|name:&str,args:Value| {
        let v=init_session_and_call(&gateway,&auth,&token,base,"tools/call",json!({"name":name,"arguments":args}));
        assert_eq!(v["result"]["isError"],false,"{v}");
        serde_json::from_str::<Value>(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let marker_cmd=|name:&str|format!("[IO.File]::WriteAllText((Join-Path (Get-Location) '{name}.start'),'yes'); Start-Sleep -Seconds 30; [IO.File]::WriteAllText((Join-Path (Get-Location) '{name}.end'),'bad')");
    let wait_started=|name:&str| {
        let until=Instant::now()+Duration::from_secs(8);
        while !root.join(format!("{name}.start")).exists() {
            assert!(Instant::now()<until,"{name} did not start");thread::sleep(Duration::from_millis(20));
        }
    };
    let wait_cancel=|id:&str| {
        let until=Instant::now()+Duration::from_secs(8);
        loop {
            let v=call("get_preset_task",json!({"task_id":id}));
            if v["terminal"]==true {assert_eq!(v["state"],"cancelled","{v}");break;}
            assert!(Instant::now()<until,"task did not cancel");thread::sleep(Duration::from_millis(30));
        }
    };
    // Both synchronous and asynchronous Shell use the same authorization policy.
    let g=Arc::clone(&gateway);let a=Arc::clone(&auth);let t=token.clone();
    let cmd=marker_cmd("sync");
    let worker=thread::spawn(move||init_session_and_call(&g,&a,&t,base,"tools/call",
        json!({"name":"run_powershell","arguments":{"command":cmd,"timeout_sec":60}})));
    wait_started("sync");
    let async_task=call("start_powershell_task",json!({"command":marker_cmd("async"),"request_key":"e5-shell","timeout_sec":60}));
    let id=async_task["task_id"].as_str().unwrap().to_owned();
    wait_started("async");
    let before=Instant::now();
    gateway.lock().unwrap().set_shell_enabled(false);
    wait_cancel(&id);
    let v=worker.join().unwrap();
    let result:Value=serde_json::from_str(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(result["cancelled"],true,"{v}");
    assert!(before.elapsed()<Duration::from_secs(5));
    assert!(!root.join("sync.end").exists()&&!root.join("async.end").exists());
    // Re-enable cannot revive the cancelled worker.
    {let mut g=gateway.lock().unwrap();g.set_shell_enabled(true);g.set_shell_auto_approve(true);}
    let old=call("start_powershell_task",json!({"command":marker_cmd("async"),"request_key":"e5-shell","timeout_sec":60}));
    assert_eq!(old["task_id"],id);assert_eq!(old["state"],"cancelled");
    let next=call("start_powershell_task",json!({"command":marker_cmd("auto"),"request_key":"e5-auto","timeout_sec":60}));
    let next_id=next["task_id"].as_str().unwrap().to_owned();
    wait_started("auto");
    gateway.lock().unwrap().set_shell_auto_approve(false);
    wait_cancel(&next_id);
    assert!(!root.join("auto.end").exists());
    let pending=call("start_powershell_task",json!({"command":marker_cmd("pending"),"request_key":"e5-pending"}));
    let pending_id=pending["task_id"].as_str().unwrap().to_owned();
    gateway.lock().unwrap().set_permission(PermissionLevel::AutoRead);
    assert!(gateway.lock().unwrap().review_ticket(&pending_id,true).is_err());
    assert_eq!(call("get_preset_task",json!({"task_id":pending_id}))["state"],"cancelled");
    assert!(!root.join("pending.start").exists());
    // A synchronous approval already detached from the gateway must also
    // lose its authority before the worker begins.
    let approved=call("run_powershell",json!({"command":marker_cmd("detached")}));
    let approval_id=approved["request_id"].as_str().unwrap().to_owned();
    let job=match gateway.lock().unwrap().review_ticket(&approval_id,true).unwrap(){
        gateway::ReviewOutcome::RunShell(job)=>job,_=>panic!("expected shell job")
    };
    gateway.lock().unwrap().set_shell_enabled(false);
    gateway::run_approved_shell(&gateway,job,&AtomicBool::new(false),&|_,_|{});
    assert!(!root.join("detached.start").exists());
    // Shell off does not revoke an independently configured preset.
    let python=Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("runtime/python/python.exe");
    let preset=PresetCommand{name:"e5-preset".into(),command:python.to_string_lossy().into_owned(),
        args:vec!["-B".into(),"-c".into(),"import pathlib,time; pathlib.Path('preset.start').write_text('yes'); time.sleep(30); pathlib.Path('preset.end').write_text('bad')".into()],description:String::new()};
    gateway.lock().unwrap().set_presets(vec![preset]);
    let task=call("start_preset_task",json!({"name":"e5-preset","request_key":"e5-preset"}));
    let pid=task["task_id"].as_str().unwrap().to_owned();
    wait_started("preset");
    gateway.lock().unwrap().set_shell_enabled(false);
    assert_eq!(call("get_preset_task",json!({"task_id":pid}))["state"],"running");
    gateway.lock().unwrap().set_presets(vec![]);
    wait_cancel(&pid);
    assert!(!root.join("preset.end").exists());
    println!("E5_POLICY real sync+async cancellation, auto approval revocation, pending/detached approval invalidation and preset revocation PASS");
}

#[cfg(windows)]
#[test]
fn e5_oauth_revocation_isolates_owner_execution_and_approvals() {
    use std::time::Instant;
    let (_temp,root)=temp_workspace();
    let mut gw=Gateway::new(FilesystemService::active_workspace(&root).unwrap(),PermissionLevel::DirectReadWrite,true);
    gw.set_workspace_root(root.clone());
    let gateway=Arc::new(Mutex::new(gw));
    let auth=Arc::new(BuiltinOAuth::new());
    let base="https://demo.trycloudflare.com";
    let a=mint_test_token(&gateway,&auth,base);
    let b=mint_test_token(&gateway,&auth,base);
    // Resolve the client IDs through the real authenticated principal mapping,
    // rather than relying on registration order.
    let clients=auth.snapshot().1;
    assert_eq!(clients.len(),2);
    let make=|token:&str,name:&str,args:Value|init_session_and_call(&gateway,&auth,token,base,"tools/call",json!({"name":name,"arguments":args}));
    let pending=make(&a,"run_powershell",json!({"command":"Write-Output never"}));
    assert_eq!(pending["result"]["isError"],false);
    let p:Value=serde_json::from_str(pending["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let id=p["request_id"].as_str().unwrap().to_owned();
    let owner=gateway.lock().unwrap().tickets[&id].owner.clone();
    let client=clients.iter().find(|c|oauth::sha256_hex(&format!("builtin\n{}",c.id))==owner).unwrap().id.clone();
    let other=make(&b,"run_powershell",json!({"command":"Write-Output retained"}));
    let op:Value=serde_json::from_str(other["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let other_id=op["request_id"].as_str().unwrap().to_owned();
    let job=match gateway.lock().unwrap().review_ticket(&id,true).unwrap(){
        gateway::ReviewOutcome::RunShell(job)=>job,_=>panic!("expected shell job")
    };
    // Simulate the exact production lock order and revocation transaction.
    let session_count=gateway.lock().unwrap().session_count();
    {let mut g=gateway.lock().unwrap();auth.revoke_client(&client).unwrap();g.revoke_owner(&owner);}
    assert_eq!(gateway.lock().unwrap().session_count(),session_count-1);
    assert!(job.cancelled.load(Ordering::Acquire));
    assert!(!gateway.lock().unwrap().tickets.contains_key(&id));
    assert!(gateway.lock().unwrap().tickets.contains_key(&other_id));
    let before=Instant::now();
    gateway::run_approved_shell(&gateway,job,&AtomicBool::new(false),&|_,_|{});
    assert!(before.elapsed()<Duration::from_secs(2));
    let retained=make(&b,"check_file_request",json!({"request_id":other_id}));
    assert_eq!(retained["result"]["isError"],false);
    println!("E5_OAUTH revoked detached job, session and ticket; other owner retained PASS");
}
