use crate::mcp::V1_CORE_TOOL_NAMES;

use super::*;

#[test]
fn public_tool_schemas_remain_complete_across_long_multi_tool_sessions() {
    fn listed_names(response: &ClientResponse) -> Vec<&str> {
        response.body["result"]["tools"]
            .as_array()
            .expect("tools/list array")
            .iter()
            .map(|tool| tool["name"].as_str().expect("public tool name"))
            .collect()
    }

    let fixture = PublicRuntimeFixture::start(PermissionMode::Full);
    let pep = fixture.runtime();
    let initialized = initialize(pep.port(), 40_000);
    let session = initialized.session.expect("downstream MCP session");
    assert_eq!(
        post(
            pep.port(),
            Some(&session),
            &json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
        )
        .status,
        202
    );
    assert_eq!(get_sse(pep.port(), &session).status, 200);

    let expected = V1_CORE_TOOL_NAMES
        .iter()
        .copied()
        .chain(std::iter::once("elevated_exec"))
        .collect::<Vec<_>>();
    let mut next_id = 40_001u64;
    for turn in 0..32 {
        if turn == 8 {
            pep.set_simulated_permission_for_test(PermissionMode::Edit);
        } else if turn == 20 {
            pep.set_simulated_permission_for_test(PermissionMode::Full);
        }
        let (name, arguments) = match turn % 4 {
            0 => ("workspace_context", json!({"detail":"compact"})),
            1 => ("filesystem", json!({"action":"stat","path":"probe.txt"})),
            2 => (
                "document_workflow",
                json!({"action":"inspect","path":"probe.txt","max_lines":8}),
            ),
            _ => ("git_workflow", json!({"action":"status","path":"."})),
        };
        let response = public_tool_call(pep.port(), &session, next_id, name, arguments);
        next_id += 1;
        assert_eq!(response.status, 200, "turn={turn} tool={name}");

        if turn % 4 == 3 {
            let listed = post(
                pep.port(),
                Some(&session),
                &json!({"jsonrpc":"2.0","id":next_id,"method":"tools/list","params":{}}),
            );
            next_id += 1;
            assert_eq!(listed_names(&listed), expected, "turn={turn}");
        }
    }

    pep.set_simulated_permission_for_test(PermissionMode::Edit);
    let context = public_tool_call(
        pep.port(),
        &session,
        next_id,
        "workspace_context",
        json!({"detail":"compact"}),
    );
    let capabilities = &context.body["result"]["structuredContent"]["data"]["capabilities"];
    assert_eq!(capabilities["tool_schema_projection"], "stable");
    assert_eq!(
        capabilities["public_tools"].as_array().unwrap().len(),
        expected.len()
    );
    assert!(
        !capabilities["policy_allowed_tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "exec_command")
    );
    let denied = public_tool_call(
        pep.port(),
        &session,
        next_id + 1,
        "exec_command",
        json!({"command":"echo must-not-run","shell":"cmd"}),
    );
    assert_tool_error(&denied, "PolicyDenied");
    let listed = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":next_id + 2,"method":"tools/list","params":{}}),
    );
    assert_eq!(listed_names(&listed), expected);
    assert_eq!(
        get_sse(pep.port(), &session).status,
        204,
        "permission changes must not announce a schema deletion"
    );

    fixture.shutdown();
}

#[test]
fn downstream_mcp_sessions_coexist_and_same_catalog_policy_replacement_preserves_them() {
    let root = repo_root();
    let workspace = temp_workspace();
    let coding = CodingToolsRuntime::start(
        CodingToolsRuntimeConfig::new(
            &root,
            &workspace,
            free_port(),
            CodingToolsPermissionMode::Trusted,
        ),
        InternalBearer::new(SYNTHETIC_BEARER).unwrap(),
        Duration::from_secs(10),
    )
    .expect("bundled MCP ready");
    let pep = PolicyEnforcementRuntime::start(coding, policy(&root), PermissionMode::Full)
        .expect("multi-session PEP ready");

    let session_a = initialize(pep.port(), 640)
        .session
        .expect("downstream MCP session A");
    let session_b = initialize(pep.port(), 641)
        .session
        .expect("downstream MCP session B");
    assert_ne!(session_a, session_b);

    for (id, session) in [(642, &session_a), (643, &session_b)] {
        assert_eq!(
            post(
                pep.port(),
                Some(session),
                &json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
            )
            .status,
            202
        );
        let response = public_tool_call(
            pep.port(),
            session,
            id,
            "workspace_context",
            json!({"detail":"compact"}),
        );
        assert_eq!(response.status, 200, "session {session} must remain live");
        assert_eq!(response.body["result"]["isError"], false);
    }

    pep.replace_policy(policy(&root))
        .expect("same-catalog policy replacement");
    for (id, session) in [(644, &session_a), (645, &session_b)] {
        let response = public_tool_call(
            pep.port(),
            session,
            id,
            "workspace_context",
            json!({"detail":"compact"}),
        );
        assert_eq!(
            response.status, 200,
            "same catalog replacement must not invalidate session {session}"
        );
        assert_eq!(response.body["result"]["isError"], false);
    }

    let _coding = pep.stop().unwrap();
    let _ = fs::remove_dir_all(workspace);
}

#[test]
fn actual_bundled_mcp_is_reached_only_through_loopback_policy_server() {
    let root = repo_root();
    let workspace = temp_workspace();
    let coding = CodingToolsRuntime::start(
        CodingToolsRuntimeConfig::new(
            &root,
            &workspace,
            free_port(),
            CodingToolsPermissionMode::Trusted,
        ),
        InternalBearer::new(SYNTHETIC_BEARER).unwrap(),
        Duration::from_secs(10),
    )
    .expect("bundled MCP ready");
    let coding_pid = coding.process_snapshot().pid;
    let pep = PolicyEnforcementRuntime::start(coding, policy(&root), PermissionMode::Full)
        .expect("PEP listener ready");
    assert!(pep.endpoint().starts_with("http://127.0.0.1:"));
    assert!(pep.is_running());
    assert!(!format!("{pep:?}").contains(SYNTHETIC_BEARER));

    let initialized = initialize(pep.port(), 1);
    assert_eq!(initialized.status, 200);
    assert_eq!(
        initialized.body["result"]["protocolVersion"],
        CURRENT_PROTOCOL_VERSION
    );
    let session = initialized.session.expect("downstream MCP session");
    let notified = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
    );
    assert_eq!(notified.status, 202);

    let full_tools = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
    );
    let full_catalog = full_tools.body["result"]["tools"].as_array().unwrap();
    assert_eq!(full_catalog.len(), 10);
    assert!(
        full_catalog
            .iter()
            .any(|tool| tool["name"] == "exec_command")
    );
    assert!(
        full_catalog
            .iter()
            .any(|tool| tool["name"] == "elevated_exec")
    );
    let elevated_schema = full_catalog
        .iter()
        .find(|tool| tool["name"] == "elevated_exec")
        .expect("stable elevated_exec definition");
    assert_eq!(elevated_schema["inputSchema"]["type"], "object");
    for property in [
        "operation",
        "program",
        "args",
        "shell",
        "command",
        "workdir",
        "action",
        "path",
        "destination",
        "content_base64",
        "recursive",
        "timeout_ms",
        "max_output_bytes",
    ] {
        assert!(
            elevated_schema["inputSchema"]["properties"][property].is_object(),
            "elevated_exec top-level property missing: {property}"
        );
    }
    assert!(
        elevated_schema["inputSchema"].get("oneOf").is_none(),
        "elevated_exec public input schema must remain a directly projectable top-level object"
    );

    for private in [
        "read_file",
        "apply_patch",
        "git_status",
        "write_stdin",
        "server_info",
    ] {
        assert!(
            !full_catalog.iter().any(|tool| tool["name"] == private),
            "private upstream tool leaked into public registry: {private}"
        );
    }
    let raw_private = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":"raw-private","method":"tools/call",
            "params":{"name":"read_file","arguments":{"path":"probe.txt"}}
        }),
    );
    assert_tool_error(&raw_private, "CapabilityDenied");

    pep.set_simulated_permission_for_test(PermissionMode::Edit);
    let refreshed_full_call = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"exec_command","arguments":{"command":"echo must-not-run"}}
        }),
    );
    assert_eq!(refreshed_full_call.status, 200);
    assert_tool_error(&refreshed_full_call, "PolicyDenied");
    let edit_session = session.clone();
    let denied = post(
        pep.port(),
        Some(&edit_session),
        &json!({
            "jsonrpc":"2.0","id":32,"method":"tools/call",
            "params":{"name":"exec_command","arguments":{"command":"echo must-not-run"}}
        }),
    );
    assert_tool_error(&denied, "PolicyDenied");
    let denied_timing = pep.current_task_projection().timing_snapshot();
    assert_eq!(denied_timing.status, CurrentTaskStatus::Idle);
    assert_eq!(
        denied_timing.last_tool.as_ref().map(|tool| tool.kind),
        Some(TaskKind::ExecuteCommand)
    );

    let edit_tools = post(
        pep.port(),
        Some(&edit_session),
        &json!({"jsonrpc":"2.0","id":4,"method":"tools/list","params":{}}),
    );
    let edit_tool_names = edit_tools.body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(edit_tool_names.len(), 10);
    assert!(edit_tool_names.contains(&"agent_workflow"));
    assert!(edit_tool_names.contains(&"elevated_exec"));
    assert!(edit_tool_names.contains(&"task_control"));
    for process_tool in ["exec_command", "command_control"] {
        assert!(edit_tool_names.contains(&process_tool));
    }

    let read_started = Instant::now();
    let read = post(
        pep.port(),
        Some(&edit_session),
        &json!({
            "jsonrpc":"2.0","id":5,"method":"tools/call",
            "params":{"name":"document_workflow","arguments":{"action":"inspect","path":"probe.txt"}}
        }),
    );
    let read_round_trip = read_started.elapsed();
    assert!(
        read.body.get("result").is_some(),
        "allowed document_workflow inspect must forward: {}",
        read.body
    );
    assert!(
        read_round_trip < Duration::from_millis(500),
        "UI presentation retention must not delay real MCP response: {read_round_trip:?}"
    );
    let timing = pep.current_task_projection().timing_snapshot();
    assert_eq!(timing.status, CurrentTaskStatus::Idle);
    assert_eq!(
        timing.last_tool.as_ref().map(|tool| tool.kind),
        Some(TaskKind::ReadFile)
    );

    pep.set_simulated_permission_for_test(PermissionMode::Full);
    let refreshed_full_tools = post(
        pep.port(),
        Some(&edit_session),
        &json!({"jsonrpc":"2.0","id":"cached-full","method":"tools/list","params":{}}),
    );
    assert_eq!(refreshed_full_tools.status, 200);
    let full_session = edit_session.clone();
    let cached_full = post(
        pep.port(),
        Some(&full_session),
        &json!({"jsonrpc":"2.0","id":"fresh-full","method":"tools/list","params":{}}),
    );
    assert!(
        cached_full.body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "exec_command")
    );

    let unknown_action = post(
        pep.port(),
        Some(&full_session),
        &json!({
            "jsonrpc":"2.0","id":"unknown-public-action","method":"tools/call",
            "params":{"name":"git_workflow","arguments":{"action":"future_private_action"}}
        }),
    );
    assert_tool_error(&unknown_action, "CapabilityDenied");
    assert_eq!(
        pep.current_task_projection().snapshot(),
        CurrentTaskStatus::Idle
    );

    let base_policy = fs::read_to_string(root.join("runtime-policy.toml")).unwrap();
    let narrowed_policy = base_policy
        .replace(
            "edit_tools = [\"workspace_context\", \"agent_workflow\", \"filesystem\", \"task_control\", \"git_workflow\", \"document_workflow\", \"view_image\"]",
            "edit_tools = [\"workspace_context\", \"filesystem\", \"git_workflow\", \"document_workflow\", \"view_image\"]",
        )
        .replace(
            "full_tools = [\"workspace_context\", \"agent_workflow\", \"filesystem\", \"exec_command\", \"command_control\", \"task_control\", \"git_workflow\", \"document_workflow\", \"view_image\"]",
            "full_tools = [\"workspace_context\", \"filesystem\", \"git_workflow\", \"document_workflow\", \"view_image\"]",
        )
        .replace(
            "elevated_tools = [\"workspace_context\", \"agent_workflow\", \"filesystem\", \"exec_command\", \"command_control\", \"task_control\", \"git_workflow\", \"document_workflow\", \"view_image\"]",
            "elevated_tools = [\"workspace_context\", \"filesystem\", \"git_workflow\", \"document_workflow\", \"view_image\"]",
        );
    pep.replace_policy(CapabilityPolicy::from_toml(&narrowed_policy).unwrap())
        .expect("live public policy narrowing");
    let refreshed_policy_call = post(
        pep.port(),
        Some(&full_session),
        &json!({
            "jsonrpc":"2.0","id":"stale-policy-call","method":"tools/call",
            "params":{"name":"exec_command","arguments":{"command":"echo cached-list-must-not-run"}}
        }),
    );
    assert_tool_error(&refreshed_policy_call, "PolicyDenied");
    let narrowed_session = full_session.clone();
    let narrowed_denied = post(
        pep.port(),
        Some(&narrowed_session),
        &json!({
            "jsonrpc":"2.0","id":"narrowed-denied","method":"tools/call",
            "params":{"name":"exec_command","arguments":{"command":"echo cached-list-must-not-run"}}
        }),
    );
    assert_tool_error(&narrowed_denied, "PolicyDenied");
    assert_eq!(
        pep.current_task_projection().snapshot(),
        CurrentTaskStatus::Idle
    );
    let narrowed_tools = post(
        pep.port(),
        Some(&narrowed_session),
        &json!({"jsonrpc":"2.0","id":"narrowed-tools","method":"tools/list","params":{}}),
    );
    assert!(
        narrowed_tools.body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "exec_command"),
        "policy changes must not remove a public schema"
    );
    let reinitialized = initialize(pep.port(), 6);
    let new_session = reinitialized.session.unwrap();
    assert_ne!(new_session, narrowed_session);
    let still_live = post(
        pep.port(),
        Some(&narrowed_session),
        &json!({"jsonrpc":"2.0","id":7,"method":"ping","params":{}}),
    );
    assert_eq!(still_live.status, 200);
    assert_eq!(delete(pep.port(), &narrowed_session), 204);
    assert_eq!(delete(pep.port(), &new_session), 204);

    let pep_port = pep.port();
    let mut coding = pep.stop().expect("PEP stop returns owned MCP runtime");
    assert_eq!(coding.process_snapshot().pid, coding_pid);
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, pep_port)).is_err());
    coding.stop().expect("MCP Job stop");
    assert_eq!(coding.active_processes().unwrap(), 0);
    drop(coding);
    cleanup_test_directory(&workspace);
}
