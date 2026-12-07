use super::*;

#[test]
fn task_control_cancel_reaches_running_call_without_waiting_for_facade_execution_lock() {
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
        .expect("PEP listener ready");
    let initialized = initialize(pep.port(), 30);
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

    let idle_cancel = public_tool_call(
        pep.port(),
        &session,
        31,
        "task_control",
        json!({"action":"cancel"}),
    );
    assert_eq!(
        idle_cancel.body["result"]["structuredContent"]["error"]["code"], "NotFound",
        "{:#?}",
        idle_cancel.body
    );

    let port = pep.port();
    let call_session = session.clone();
    let call_started = std::time::Instant::now();
    let call = thread::spawn(move || {
        post_with_read_timeout(
            port,
            Some(&call_session),
            &json!({
                "jsonrpc":"2.0",
                "id":"task-control-me",
                "method":"tools/call",
                "params":{
                    "name":"exec_command",
                    "arguments":{
                        "command":"Start-Sleep -Seconds 10",
                        "shell":"windows_powershell",
                        "yield_time_ms":10000,
                        "timeout_ms":20000,
                        "max_output_bytes":4096
                    }
                }
            }),
            Duration::from_secs(6),
        )
    });

    let running_deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !matches!(
        pep.current_task_projection().latest_snapshot(),
        CurrentTaskStatus::Active(ref task) if task.state == TaskExecutionState::Running
    ) {
        assert!(
            std::time::Instant::now() < running_deadline,
            "tool call never became actually Running"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let cancel_started = std::time::Instant::now();
    let cancel = public_tool_call(
        pep.port(),
        &session,
        32,
        "task_control",
        json!({"action":"cancel"}),
    );
    assert!(
        cancel_started.elapsed() < Duration::from_secs(2),
        "task_control cancel blocked behind the facade execution mutex"
    );
    let cancel_data = &cancel.body["result"]["structuredContent"]["data"];
    assert_eq!(
        cancel_data["cancellation_requested"], true,
        "{:#?}",
        cancel.body
    );
    assert!(
        matches!(cancel_data["state"].as_str(), Some("active" | "idle")),
        "the cancellation ACK must publish its truthful instantaneous lifecycle: {:#?}",
        cancel.body
    );
    assert!(
        cancel.body["result"]["structuredContent"]["data"]["cancelled_requests"]
            .as_u64()
            .is_some_and(|count| count >= 1),
        "{:#?}",
        cancel.body
    );

    let result = call.join().expect("tools/call client thread");
    assert!(
        call_started.elapsed() < Duration::from_secs(5),
        "task_control cancellation did not interrupt the long command"
    );
    assert_eq!(result.body["result"]["isError"], true, "{:#?}", result.body);
    assert_eq!(
        result.body["result"]["structuredContent"]["error"]["code"], "ProcessCancelled",
        "{:#?}",
        result.body
    );
    assert_eq!(
        result.body["result"]["structuredContent"]["data"]["status"], "cancelled",
        "{:#?}",
        result.body
    );
    assert_eventually(
        "cancelled foreground task did not converge to Idle",
        Duration::from_secs(2),
        || pep.current_task_projection().latest_snapshot() == CurrentTaskStatus::Idle,
    );

    let mut coding = pep
        .stop()
        .expect("PEP stop after task_control cancellation");
    coding
        .stop()
        .expect("MCP Job stop after task_control cancellation");
    assert_eq!(coding.active_processes().unwrap(), 0);
    drop(coding);
    cleanup_test_directory(&workspace);
}

#[test]
fn edit_task_control_cancel_reaches_running_filesystem_hash() {
    let root = repo_root();
    let workspace = temp_workspace();
    let large = workspace.join("large-fs-cancel.bin");
    fs::File::create(&large)
        .unwrap()
        .set_len(8 * 1024 * 1024 * 1024)
        .unwrap();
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
    let pep = PolicyEnforcementRuntime::start(coding, policy(&root), PermissionMode::Edit)
        .expect("PEP listener ready");
    let initialized = initialize(pep.port(), 330);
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

    let port = pep.port();
    let call_session = session.clone();
    let call_started = Instant::now();
    let call = thread::spawn(move || {
        post_with_read_timeout(
            port,
            Some(&call_session),
            &json!({
                "jsonrpc":"2.0",
                "id":"filesystem-cancel-me",
                "method":"tools/call",
                "params":{
                    "name":"filesystem",
                    "arguments":{"action":"hash","path":"large-fs-cancel.bin"}
                }
            }),
            Duration::from_secs(6),
        )
    });

    let running_deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(
        pep.current_task_projection().latest_snapshot(),
        CurrentTaskStatus::Active(ref task) if task.state == TaskExecutionState::Running
    ) {
        assert!(
            Instant::now() < running_deadline,
            "filesystem hash never became actually Running"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let cancel_started = Instant::now();
    let cancel = public_tool_call(
        pep.port(),
        &session,
        331,
        "task_control",
        json!({"action":"cancel"}),
    );
    assert!(
        cancel_started.elapsed() < Duration::from_secs(2),
        "filesystem task_control cancel blocked"
    );
    assert_eq!(
        cancel.body["result"]["structuredContent"]["data"]["state"], "idle",
        "{:#?}",
        cancel.body
    );
    assert!(
        cancel.body["result"]["structuredContent"]["data"]["cancelled_requests"]
            .as_u64()
            .is_some_and(|count| count >= 1),
        "{:#?}",
        cancel.body
    );

    let result = call.join().expect("filesystem tools/call client thread");
    assert!(
        call_started.elapsed() < Duration::from_secs(5),
        "filesystem cancellation did not interrupt the large hash"
    );
    assert_eq!(
        result.body["result"]["structuredContent"]["error"]["code"], "ProcessCancelled",
        "{:#?}",
        result.body
    );

    let mut coding = pep.stop().expect("PEP stop after filesystem cancellation");
    coding
        .stop()
        .expect("MCP Job stop after filesystem cancellation");
    assert_eq!(coding.active_processes().unwrap(), 0);
    drop(coding);
    cleanup_test_directory(&workspace);
}

#[test]
fn task_control_cancel_owns_detached_public_command_session() {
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
        .expect("PEP listener ready");
    let initialized = initialize(pep.port(), 321);
    let session = initialized.session.expect("downstream MCP session");
    let other_session = initialize(pep.port(), 326)
        .session
        .expect("other downstream MCP session");
    assert_eq!(
        post(
            pep.port(),
            Some(&session),
            &json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
        )
        .status,
        202
    );
    assert_eq!(
        post(
            pep.port(),
            Some(&other_session),
            &json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
        )
        .status,
        202
    );

    let started = Instant::now();
    let running = public_tool_call(
        pep.port(),
        &session,
        322,
        "exec_command",
        json!({
            "command":"Start-Sleep -Seconds 10; Write-Output SHOULD_NOT_COMPLETE",
            "shell":"windows_powershell",
            "yield_time_ms":0,
            "timeout_ms":20000,
            "max_output_bytes":4096
        }),
    );
    assert_eq!(
        running.body["result"]["structuredContent"]["data"]["status"], "running",
        "{:#?}",
        running.body
    );
    let public_session = running.body["result"]["structuredContent"]["data"]["session_id"]
        .as_str()
        .expect("detached public session")
        .to_string();

    let task_id = running.body["result"]["structuredContent"]["data"]["task_id"]
        .as_str()
        .expect("detached task id")
        .to_string();
    let adoption_token = running.body["result"]["structuredContent"]["data"]["adoption_token"]
        .as_str()
        .expect("detached adoption credential")
        .to_string();
    let isolated_cancel = public_tool_call(
        pep.port(),
        &other_session,
        3221,
        "task_control",
        json!({"action":"cancel"}),
    );
    assert_eq!(
        isolated_cancel.body["result"]["structuredContent"]["error"]["code"], "TaskNotOwned",
        "another live MCP session cannot cancel an execution by discovering its ID: {:#?}",
        isolated_cancel.body
    );
    assert_eq!(
        delete(pep.port(), &session),
        204,
        "closing the transport session must not erase a detached PublicSession capability"
    );

    let cross_session_poll = public_tool_call(
        pep.port(),
        &other_session,
        327,
        "command_control",
        json!({"action":"poll","session_id":public_session,"wait_ms":0}),
    );
    assert_eq!(
        cross_session_poll.body["result"]["structuredContent"]["error"]["code"], "TaskNotOwned",
        "{:#?}",
        cross_session_poll.body
    );

    let isolated_list = public_tool_call(
        pep.port(),
        &other_session,
        3271,
        "task_control",
        json!({"action":"list"}),
    );
    assert_eq!(
        isolated_list.body["result"]["structuredContent"]["data"]["tasks"],
        json!([]),
        "task list must not enumerate another MCP session's task capability: {:#?}",
        isolated_list.body
    );
    assert_eq!(
        isolated_list.body["result"]["structuredContent"]["data"]["executions"],
        json!([]),
        "task list must not enumerate another MCP session's detached execution: {:#?}",
        isolated_list.body
    );

    let cross_session_get = public_tool_call(
        pep.port(),
        &other_session,
        3281,
        "task_control",
        json!({"action":"get","task_id":task_id.clone()}),
    );
    assert_eq!(
        cross_session_get.body["result"]["structuredContent"]["error"]["code"], "TaskNotOwned",
        "a TaskId is an identifier, not an authorization credential: {:#?}",
        cross_session_get.body
    );

    let adopted = public_tool_call(
        pep.port(),
        &other_session,
        3280,
        "command_control",
        json!({"action":"adopt","session_id":public_session,"adoption_token":adoption_token}),
    );
    assert_eq!(
        adopted.body["result"]["structuredContent"]["data"]["adopted"],
        true
    );

    let current = public_tool_call(
        pep.port(),
        &other_session,
        3282,
        "task_control",
        json!({"action":"get"}),
    );
    assert_eq!(
        current.body["result"]["structuredContent"]["data"]["current_activity"]["task_id"],
        task_id,
        "the orphaned current execution must expose its stable TaskId: {:#?}",
        current.body
    );

    let cancel_started = Instant::now();
    let cancel = public_tool_call(
        pep.port(),
        &other_session,
        323,
        "task_control",
        json!({"action":"cancel","task_id":task_id.clone()}),
    );
    assert!(
        cancel_started.elapsed() < Duration::from_secs(2),
        "detached task cancellation blocked"
    );
    assert_eq!(
        cancel.body["result"]["structuredContent"]["data"]["cancellation_requested"], true,
        "an accepted cancellation is not the same fact as a terminal execution: {:#?}",
        cancel.body
    );
    assert!(
        cancel.body["result"]["structuredContent"]["data"]["cancelled_requests"]
            .as_u64()
            .is_some_and(|count| count >= 1),
        "{:#?}",
        cancel.body
    );

    let replay = poll_public_command_to_terminal(
        pep.port(),
        &other_session,
        324,
        &public_session,
        Duration::from_secs(30),
    );
    assert_eq!(
        replay.body["result"]["structuredContent"]["ok"], true,
        "{:#?}",
        replay.body
    );
    assert!(replay.body["result"]["structuredContent"]["error"].is_null());
    assert_eq!(
        replay.body["result"]["structuredContent"]["data"]["status"],
        "cancelled"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "detached command ran near its natural duration"
    );

    let task = public_tool_call(
        pep.port(),
        &other_session,
        325,
        "task_control",
        json!({"action":"get"}),
    );
    assert_eq!(
        task.body["result"]["structuredContent"]["data"]["last_activity"]["outcome"],
        "cancelled",
        "{:#?}",
        task.body
    );
    assert_eq!(
        task.body["result"]["structuredContent"]["data"]["last_activity"]["error_code"],
        "ProcessCancelled"
    );
    assert_eq!(
        pep.current_task_projection().latest_snapshot(),
        CurrentTaskStatus::Idle
    );

    let second = public_tool_call(
        pep.port(),
        &other_session,
        329,
        "exec_command",
        json!({
            "command":"$line=[Console]::In.ReadLine(); Write-Output ('stdin:'+ $line); Start-Sleep -Seconds 10",
            "shell":"windows_powershell",
            "yield_time_ms":0,
            "timeout_ms":20000,
            "max_output_bytes":4096
        }),
    );
    let second_public_session =
        second.body["result"]["structuredContent"]["data"]["session_id"]
            .as_str()
            .expect("second detached public session")
            .to_string();
    let second_task_id = second.body["result"]["structuredContent"]["data"]["task_id"]
        .as_str()
        .expect("second detached task id")
        .to_string();

    let projection = public_tool_call(
        pep.port(),
        &other_session,
        330,
        "task_control",
        json!({"action":"get"}),
    );
    let projection_data = &projection.body["result"]["structuredContent"]["data"];
    for legacy in [
        "current_workflow",
        "current_command",
        "last_command",
        "last_terminal_command",
        "last_tool",
    ] {
        assert!(
            projection_data.get(legacy).is_none(),
            "legacy parallel projection {legacy} leaked: {projection_data:#?}"
        );
    }
    assert_eq!(projection_data["current_activity"]["state"], "running");
    assert_eq!(projection_data["current_activity"]["kind"], "command");
    assert_eq!(
        projection_data["scheduler"]["foreground_work_running"], 0,
        "detached execution must release the foreground scheduler slot"
    );
    assert_eq!(
        projection_data["scheduler"]["detached_executions_running"],
        1
    );
    assert_ne!(
        projection_data["last_activity"]["task_id"], second_task_id,
        "the completed launch task must not fabricate a completed command activity"
    );

    let write_started = Instant::now();
    let written = public_tool_call(
        pep.port(),
        &other_session,
        332,
        "command_control",
        json!({
            "action":"write",
            "session_id":second_public_session,
            "chars":"cross-session\n",
            "wait_ms":0
        }),
    );
    assert_ne!(
        written.body["result"]["structuredContent"]["error"]["code"], "SessionUnavailable",
        "{:#?}",
        written.body
    );
    assert!(
        write_started.elapsed() < Duration::from_millis(1_500),
        "write exceeded wait_ms plus transport headroom"
    );
    let kill_started = Instant::now();
    let mut killed = public_tool_call(
        pep.port(),
        &other_session,
        333,
        "command_control",
        json!({"action":"kill","session_id":second_public_session,"wait_ms":0}),
    );
    assert!(
        kill_started.elapsed() < Duration::from_millis(1_500),
        "kill exceeded wait_ms plus transport headroom"
    );
    if killed.body["result"]["structuredContent"]["error"]["code"] == "OperationTimedOut" {
        killed = poll_public_command_to_terminal(
            pep.port(),
            &other_session,
            33301,
            &second_public_session,
            Duration::from_secs(30),
        );
    }
    assert_eq!(
        killed.body["result"]["structuredContent"]["data"]["status"], "cancelled",
        "{:#?}",
        killed.body
    );
    let cancelled_poll = public_tool_call(
        pep.port(),
        &other_session,
        3331,
        "command_control",
        json!({"action":"poll","session_id":second_public_session,"wait_ms":0}),
    );
    assert_eq!(
        cancelled_poll.body["result"]["structuredContent"]["ok"], true,
        "kill and terminal poll must share one cancelled envelope: {:#?}",
        cancelled_poll.body
    );
    assert_eq!(
        cancelled_poll.body["result"]["structuredContent"]["data"]["status"],
        "cancelled"
    );
    assert!(cancelled_poll.body["result"]["structuredContent"]["error"].is_null());

    let prepared = public_tool_call(
        pep.port(),
        &other_session,
        334,
        "agent_workflow",
        json!({
            "action":"bugfix",
            "phase":"prepare",
            "objective":"verify durable workflow cancellation after MCP reinitialize"
        }),
    );
    let workflow_task_id = prepared.body["result"]["structuredContent"]["data"]["task_id"]
        .as_str()
        .expect("prepared durable workflow task id")
        .to_string();
    let workflow_adoption_token =
        prepared.body["result"]["structuredContent"]["data"]["adoption_token"]
            .as_str()
            .expect("prepared workflow adoption credential")
            .to_string();
    let reconnected_session = initialize(pep.port(), 3340)
        .session
        .expect("reconnected MCP session");
    let implicit_cross_session_cancel = public_tool_call(
        pep.port(),
        &reconnected_session,
        33401,
        "task_control",
        json!({"action":"cancel"}),
    );
    assert_eq!(
        implicit_cross_session_cancel.body["result"]["structuredContent"]["error"]["code"],
        "TaskNotOwned",
        "untargeted cancel must not report success for another live Session's workflow: {:#?}",
        implicit_cross_session_cancel.body
    );
    let resumed_after_reconnect = public_tool_call(
        pep.port(),
        &reconnected_session,
        33402,
        "agent_workflow",
        json!({"action":"resume","task_id":workflow_task_id.clone(),"adoption_token":workflow_adoption_token}),
    );
    assert_eq!(
        resumed_after_reconnect.body["result"]["structuredContent"]["data"]["state"],
        "prepared",
        "the stable TaskId must atomically transfer durable workflow ownership after reconnect: {:#?}",
        resumed_after_reconnect.body
    );
    assert_eq!(
        resumed_after_reconnect.body["result"]["structuredContent"]["data"]["task_id"],
        workflow_task_id
    );
    let edited_after_reconnect = public_tool_call(
        pep.port(),
        &reconnected_session,
        3341,
        "agent_workflow",
        json!({
            "action":"bugfix",
            "phase":"edit",
            "task_id":workflow_task_id,
            "patch":"*** Begin Patch\n*** Add File: reconnect-edit.txt\n+owned by durable task capability\n*** End Patch"
        }),
    );
    assert_eq!(
        edited_after_reconnect.body["result"]["structuredContent"]["data"]["state"], "editing",
        "a durable task capability must survive MCP transport reinitialization: {:#?}",
        edited_after_reconnect.body
    );
    assert!(workspace.join("reconnect-edit.txt").is_file());
    let visible_workflow = public_tool_call(
        pep.port(),
        &reconnected_session,
        3342,
        "task_control",
        json!({"action":"get"}),
    );
    let visible_workflow_data = &visible_workflow.body["result"]["structuredContent"]["data"];
    assert_eq!(
        visible_workflow_data["current_activity"]["task_id"], workflow_task_id,
        "a blocking durable workflow must expose its stable identity"
    );
    assert!(visible_workflow_data.get("current_step").is_none());
    assert!(visible_workflow_data.get("next_step").is_none());
    let cancel_workflow = public_tool_call(
        pep.port(),
        &reconnected_session,
        335,
        "task_control",
        json!({"action":"cancel","task_id":workflow_task_id}),
    );
    assert_eq!(
        cancel_workflow.body["result"]["structuredContent"]["data"]["workflow_cancelled"], true,
        "{:#?}",
        cancel_workflow.body
    );
    assert_eq!(
        cancel_workflow.body["result"]["structuredContent"]["data"]["durable_task_cancelled"],
        true,
        "{:#?}",
        cancel_workflow.body
    );
    let replacement = public_tool_call(
        pep.port(),
        &reconnected_session,
        336,
        "agent_workflow",
        json!({
            "action":"diagnose",
            "phase":"prepare",
            "objective":"replacement workflow after prior durable terminal"
        }),
    );
    assert_eq!(
        replacement.body["result"]["structuredContent"]["data"]["state"], "prepared",
        "{:#?}",
        replacement.body
    );
    let replacement_task_id =
        replacement.body["result"]["structuredContent"]["data"]["task_id"]
            .as_str()
            .expect("replacement durable workflow task id");
    let replacement_cancelled = public_tool_call(
        pep.port(),
        &reconnected_session,
        337,
        "task_control",
        json!({"action":"cancel","task_id":replacement_task_id}),
    );
    assert_eq!(
        replacement_cancelled.body["result"]["structuredContent"]["data"]["workflow_cancelled"],
        true,
        "{:#?}",
        replacement_cancelled.body
    );
    let after_workflow_terminal = public_tool_call(
        pep.port(),
        &reconnected_session,
        338,
        "task_control",
        json!({"action":"get"}),
    );
    assert!(
        after_workflow_terminal.body["result"]["structuredContent"]["data"]["current_activity"]
            .is_null(),
        "terminal workflow must not remain as current presentation: {:#?}",
        after_workflow_terminal.body
    );

    let mut coding = pep.stop().expect("PEP stop after detached cancellation");
    coding
        .stop()
        .expect("MCP Job stop after detached cancellation");
    assert_eq!(coding.active_processes().unwrap(), 0);
    drop(coding);
    cleanup_test_directory(&workspace);
}

#[test]
fn public_timeout_converges_without_windows_ctrl_break_debug_mode() {
    let fixture = PublicRuntimeFixture::start(PermissionMode::Full);
    let (client, _) = PublicMcpClient::connect(fixture.runtime().port(), 326);
    let timed_out = client.call_tool(
        "exec_command",
        json!({
            "command":"Start-Sleep -Seconds 10; Write-Output SHOULD_NOT_COMPLETE",
            "shell":"windows_powershell",
            "yield_time_ms":10000,
            "timeout_ms":300,
            "max_output_bytes":4096
        }),
    );
    assert_eq!(
        timed_out.body["result"]["isError"], true,
        "{:#?}",
        timed_out.body
    );
    assert_eq!(
        timed_out.body["result"]["structuredContent"]["error"]["code"], "ProcessTimedOut",
        "{:#?}",
        timed_out.body
    );
    assert_eq!(
        timed_out.body["result"]["structuredContent"]["data"]["status"], "timed_out",
        "{:#?}",
        timed_out.body
    );
    let rendered = serde_json::to_string(&timed_out.body).unwrap();
    assert!(
        !rendered.contains("Entering debug mode"),
        "Windows timeout leaked CTRL_BREAK PowerShell debug behavior: {rendered}"
    );

    fixture.shutdown();
}
