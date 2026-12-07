use std::path::PathBuf;

use super::*;

#[test]
fn schema27_public_facade_runtime_semantics_are_real_end_to_end() {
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
        .expect("schema27 PEP ready");
    let initialized = initialize(pep.port(), 600);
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

    crate::diagnostics::reset_request_diagnostics_for_test();
    let context = public_tool_call(pep.port(), &session, 601, "workspace_context", json!({}));
    let request_events = crate::diagnostics::request_diagnostics_for_test();
    let request_start = request_events
        .iter()
        .find(|event| {
            event.kind == crate::diagnostics::RequestDiagnosticKind::Start
                && event.tool == "workspace_context"
                && event.connection_id == session
        })
        .expect("real tools/call request start diagnostic");
    let request_end = request_events
        .iter()
        .find(|event| {
            event.kind == crate::diagnostics::RequestDiagnosticKind::End
                && event.connection_id == session
        })
        .expect("real tools/call request end diagnostic");
    assert_eq!(request_start.request_id, request_end.request_id);
    assert_eq!(request_start.connection_id, session);
    assert_eq!(request_end.connection_id, session);
    assert_eq!(request_start.attempt, 1);
    assert_eq!(request_end.attempt, 1);
    assert_eq!(request_end.outcome.as_deref(), Some("success"));
    let projected_workspace = context.body["result"]["structuredContent"]["data"]["workspace"]
        .as_str()
        .expect("workspace projection");
    assert!(!projected_workspace.is_empty());
    assert!(!projected_workspace.starts_with(r"\\?\"));
    assert_eq!(
        PathBuf::from(projected_workspace).canonicalize().unwrap(),
        workspace.canonicalize().unwrap()
    );
    assert_eq!(
        context.body["result"]["structuredContent"]["data"]["default_cwd"],
        "."
    );

    crate::diagnostics::reset_request_diagnostics_for_test();
    let invalid_task_control =
        public_tool_call(pep.port(), &session, 6999, "task_control", json!({}));
    assert_ne!(invalid_task_control.body, Value::Null);
    let task_events = crate::diagnostics::request_diagnostics_for_test();
    let task_start = task_events
        .iter()
        .find(|event| {
            event.kind == crate::diagnostics::RequestDiagnosticKind::Start
                && event.tool == "task_control"
                && event.connection_id == session
        })
        .expect("task_control missing-action start diagnostic");
    let task_end = task_events
        .iter()
        .find(|event| {
            event.kind == crate::diagnostics::RequestDiagnosticKind::End
                && event.connection_id == session
        })
        .expect("task_control missing-action end diagnostic");
    assert_eq!(task_start.request_id, task_end.request_id);
    assert!(task_end.outcome.is_some());

    let absolute = public_tool_call(
        pep.port(),
        &session,
        602,
        "document_workflow",
        json!({"action":"inspect","path":workspace.join("probe.txt").to_string_lossy()}),
    );
    assert_eq!(
        absolute.body["result"]["isError"], false,
        "absolute in-workspace document input must match its relative form: {:#?}",
        absolute.body
    );

    let nonzero = public_tool_call(
        pep.port(),
        &session,
        603,
        "exec_command",
        json!({"command":"exit /b 7","shell":"cmd","yield_time_ms":10000}),
    );
    assert_eq!(nonzero.body["result"]["isError"], true);
    assert_eq!(
        nonzero.body["result"]["structuredContent"]["error"]["code"],
        "ProcessFailed"
    );
    assert_eq!(
        nonzero.body["result"]["structuredContent"]["data"]["exit_code"],
        7
    );

    let running = public_tool_call(
        pep.port(),
        &session,
        604,
        "exec_command",
        json!({
            "command":"Start-Sleep -Milliseconds 900; Write-Output LB_SCHEMA27_DONE",
            "shell":"windows_powershell",
            "yield_time_ms":0
        }),
    );
    assert_eq!(
        running.body["result"]["structuredContent"]["data"]["status"],
        "running"
    );
    let public_session = running.body["result"]["structuredContent"]["data"]["session_id"]
        .as_str()
        .expect("public session id")
        .to_string();
    assert!(public_session.starts_with("lb-session-"));
    assert!(
        !serde_json::to_string(&running.body)
            .unwrap()
            .contains("session:lb-session-")
    );

    let polled = public_tool_call(
        pep.port(),
        &session,
        605,
        "command_control",
        json!({"action":"poll","session_id":public_session,"wait_ms":25}),
    );
    assert!(polled.body.get("error").is_none(), "{:#?}", polled.body);

    let terminal_deadline = Instant::now() + Duration::from_secs(30);
    let mut terminal_poll_id = 606u64;
    let mut observed_output = String::new();
    let terminal = loop {
        let poll = public_tool_call(
            pep.port(),
            &session,
            terminal_poll_id,
            "command_control",
            json!({"action":"poll","session_id":public_session,"wait_ms":100}),
        );
        terminal_poll_id += 1;
        assert!(poll.body.get("error").is_none(), "{:#?}", poll.body);
        observed_output.push_str(
            poll.body["result"]["structuredContent"]["data"]["output"]
                .as_str()
                .unwrap_or_default(),
        );
        if poll.body["result"]["structuredContent"]["data"]["status"] != "running" {
            break poll;
        }
        assert!(
            Instant::now() < terminal_deadline,
            "schema27 command failed to converge to terminal state: {:#?}",
            poll.body
        );
        thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(
        terminal.body["result"]["structuredContent"]["data"]["status"], "completed",
        "{:#?}",
        terminal.body
    );
    assert!(
        observed_output.contains("LB_SCHEMA27_DONE"),
        "schema27 incremental output missing: {observed_output:?}"
    );

    if let Some(output_ref) =
        terminal.body["result"]["structuredContent"]["data"]["output_refs"]["stdout"].as_str()
    {
        assert!(output_ref.starts_with("lb-output-"));
        let read = public_tool_call(
            pep.port(),
            &session,
            607,
            "command_control",
            json!({"action":"read","output_ref":output_ref,"stream":"stdout","offset":0,"limit":4096}),
        );
        assert!(
            read.body["result"]["structuredContent"]["data"]["content"]
                .as_str()
                .unwrap_or_default()
                .contains("LB_SCHEMA27_DONE")
        );
    }

    let task = public_tool_call(
        pep.port(),
        &session,
        608,
        "task_control",
        json!({"action":"get"}),
    );
    assert_eq!(task.body["result"]["structuredContent"]["ok"], true);
    for field in [
        "ok",
        "state",
        "summary",
        "task_id",
        "warnings",
        "next_step",
        "output_refs",
        "data",
        "error",
    ] {
        assert!(
            task.body["result"]["structuredContent"]
                .get(field)
                .is_some(),
            "task_control real MCP response lost schema41 envelope field {field}: {:#?}",
            task.body
        );
    }
    assert!(matches!(
        task.body["result"]["structuredContent"]["data"]["state"].as_str(),
        Some("idle") | Some("active")
    ));

    let create = public_tool_call(
        pep.port(),
        &session,
        609,
        "document_workflow",
        json!({"action":"create","path":"schema27.txt","content":"alpha\nbeta\n"}),
    );
    assert_eq!(
        create.body["result"]["structuredContent"]["ok"], true,
        "{:#?}",
        create.body
    );
    let inspect = public_tool_call(
        pep.port(),
        &session,
        610,
        "document_workflow",
        json!({"action":"inspect","path":"schema27.txt"}),
    );
    assert_eq!(
        inspect.body["result"]["structuredContent"]["data"]["text"],
        "alpha\nbeta\n"
    );
    let document_sha256 = inspect.body["result"]["structuredContent"]["data"]["sha256"]
        .as_str()
        .expect("inspect returns the mutation identity")
        .to_string();
    let rebuild = public_tool_call(
        pep.port(),
        &session,
        611,
        "document_workflow",
        json!({"action":"rebuild","path":"schema27.txt","content":"gamma\ndelta\n","expected_sha256":document_sha256}),
    );
    assert_eq!(
        rebuild.body["result"]["structuredContent"]["ok"], true,
        "{:#?}",
        rebuild.body
    );
    let rebuilt = public_tool_call(
        pep.port(),
        &session,
        612,
        "document_workflow",
        json!({"action":"inspect","path":"schema27.txt"}),
    );
    assert_eq!(
        rebuilt.body["result"]["structuredContent"]["data"]["text"],
        "gamma\ndelta\n"
    );
    let convert = public_tool_call(
        pep.port(),
        &session,
        613,
        "document_workflow",
        json!({"action":"convert","source":"schema27.txt","path":"schema27-copy.txt"}),
    );
    assert_eq!(
        convert.body["result"]["structuredContent"]["ok"], true,
        "{:#?}",
        convert.body
    );
    let converted = public_tool_call(
        pep.port(),
        &session,
        614,
        "document_workflow",
        json!({"action":"inspect","path":"schema27-copy.txt"}),
    );
    assert_eq!(
        converted.body["result"]["structuredContent"]["data"]["text"],
        "gamma\ndelta\n"
    );

    let diagnose = public_tool_call(
        pep.port(),
        &session,
        615,
        "agent_workflow",
        json!({"action":"diagnose","objective":"schema27 context"}),
    );
    assert_eq!(
        diagnose.body["result"]["structuredContent"]["data"]["state"], "context_ready",
        "{:#?}",
        diagnose.body
    );
    let diagnose_command = public_tool_call(
        pep.port(),
        &session,
        616,
        "agent_workflow",
        json!({
            "action":"diagnose",
            "objective":"schema27 diagnose command",
            "commands":[{"command":"echo LB_SCHEMA27_DIAGNOSE","shell":"cmd","workdir":".","yield_time_ms":10000}]
        }),
    );
    assert_eq!(
        diagnose_command.body["result"]["isError"], false,
        "{:#?}",
        diagnose_command.body
    );
    assert_eq!(
        diagnose_command.body["result"]["structuredContent"]["data"]["state"],
        "completed"
    );
    assert!(
        diagnose_command.body["result"]["structuredContent"]["data"]["commands"][0]["output"]
            .as_str()
            .unwrap_or_default()
            .contains("LB_SCHEMA27_DIAGNOSE")
    );
    let executable_workflow = public_tool_call(
        pep.port(),
        &session,
        617,
        "agent_workflow",
        json!({
            "action":"bugfix",
            "objective":"schema27 executable orchestration",
            "commands":[{"command":"echo LB_SCHEMA27_AGENT","shell":"cmd","workdir":".","yield_time_ms":10000}]
        }),
    );
    assert_eq!(
        executable_workflow.body["result"]["structuredContent"]["data"]["state"], "completed",
        "{:#?}",
        executable_workflow.body
    );
    assert!(
        executable_workflow.body["result"]["structuredContent"]["data"]["commands"][0]["output"]
            .as_str()
            .unwrap_or_default()
            .contains("LB_SCHEMA27_AGENT")
    );

    let mut coding = pep.stop().expect("schema27 PEP stops");
    coding.stop().expect("schema27 Coding Tools runtime stops");
    cleanup_test_directory(&workspace);
}


#[test]
fn schema28_detached_command_lifecycle_is_incremental_and_durable() {
    let fixture = PublicRuntimeFixture::start(PermissionMode::Full);
    let pep = fixture.runtime();
    let (client, _) = PublicMcpClient::connect(pep.port(), 45_000);

    // Explicit stdin handshakes create causal output boundaries. This does
    // not assume a cold PowerShell process starts within a fixed delay or
    // that the OS schedules exactly one marker per transport poll.
    let mut command = client.start_detached_command(json!({
        "command":"Write-Output 'poll-1'; $null=[Console]::In.ReadLine(); Write-Output 'poll-2'; $null=[Console]::In.ReadLine(); Write-Output 'poll-3'; $line=[Console]::In.ReadLine(); Write-Output ('write:'+ $line); Start-Sleep -Seconds 30",
        "shell":"windows_powershell",
        "yield_time_ms":0,
        "timeout_ms":120000
    }));
    let public_session = command.session_id().to_string();

    for (marker, input) in [
        ("poll-1", Some("step-2\n")),
        ("poll-2", Some("step-3\n")),
        ("poll-3", Some("after-start\n")),
        ("write:after-start", None),
    ] {
        command.wait_for_output(marker, Duration::from_secs(120));
        assert_eq!(
            command.output().matches(marker).count(),
            1,
            "output was replayed: {:?}",
            command.output()
        );
        command.assert_next_poll_empty();
        if let Some(input) = input {
            command.write(input, 1_000);
        }
    }

    let killed = command.kill("TERM", 1_000);
    assert_eq!(
        killed.body["result"]["isError"], false,
        "healthy kill regressed: {:#?}",
        killed.body
    );
    assert_eq!(killed.body["result"]["structuredContent"]["ok"], true);
    assert_eq!(
        killed.body["result"]["structuredContent"]["data"]["status"],
        "cancelled"
    );

    for _ in 0..3 {
        let terminal = client.call_tool(
            "command_control",
            json!({"action":"poll","session_id":public_session}),
        );
        assert_eq!(terminal.body["result"]["structuredContent"]["ok"], true);
        assert!(terminal.body["result"]["structuredContent"]["error"].is_null());
        assert_eq!(
            terminal.body["result"]["structuredContent"]["data"]["status"],
            "cancelled"
        );
        assert_eq!(
            terminal.body["result"]["structuredContent"]["data"]["output"],
            ""
        );
    }

    let durable_terminal = client.call_tool("task_control", json!({"action":"get"}));
    let durable =
        &durable_terminal.body["result"]["structuredContent"]["data"]["last_activity"];
    assert_eq!(durable["session_id"], public_session);
    assert_eq!(durable["outcome"], "cancelled");
    assert_eq!(durable["error_code"], "ProcessCancelled");
    assert!(
        !serde_json::to_string(durable).unwrap().contains("PRIVATE_"),
        "durable terminal task-state leaked a private handle: {durable:#?}"
    );

    fixture.shutdown();
}
