use super::*;

#[test]
fn task_cancel_selection_is_explicit_and_session_local() {
    let task_a = TaskId::new("task-a");
    let task_b = TaskId::new("task-b");
    let candidates = BTreeSet::from([task_a.clone(), task_b.clone()]);

    assert_eq!(
        select_cancellable_task(None, candidates.clone())
            .unwrap_err()
            .code,
        FacadeErrorCode::TaskIdRequired
    );
    assert_eq!(
        select_cancellable_task(Some(TaskId::new("foreign")), candidates.clone())
            .unwrap_err()
            .code,
        FacadeErrorCode::TaskNotOwned
    );
    assert_eq!(
        select_cancellable_task(Some(task_a.clone()), candidates).unwrap(),
        Some(task_a.clone())
    );
    assert_eq!(
        select_cancellable_task(None, BTreeSet::from([task_a.clone()])).unwrap(),
        Some(task_a)
    );
    assert_eq!(
        select_cancellable_task(None, BTreeSet::new())
            .unwrap_err()
            .code,
        FacadeErrorCode::NotFound
    );
}

#[test]
fn runtime_unavailable_is_a_failed_task_not_a_lost_task() {
    let runtime_unavailable: Result<Value, FacadeCallError> = Ok(FacadeError::new(
        FacadeErrorCode::RuntimeUnavailable,
        "runtime is unavailable before execution starts",
        true,
    )
    .to_mcp_result());
    assert_eq!(
        task_terminal_outcome(&runtime_unavailable),
        TerminalOutcome::Failed
    );

    let previously_owned_session_lost: Result<Value, FacadeCallError> = Ok(FacadeError::new(
        FacadeErrorCode::SessionUnavailable,
        "an accepted session can no longer be observed",
        false,
    )
    .to_mcp_result());
    assert_eq!(
        task_terminal_outcome(&previously_owned_session_lost),
        TerminalOutcome::Lost
    );
}

#[test]
fn durable_task_terminal_ignores_newer_unrelated_command() {
    let workspace = temp_workspace();
    let store = ExecutionRegistry::open_at(workspace.join("owned-terminal.json")).unwrap();
    let a = store
        .start(
            TaskId::new("workflow-a"),
            PublicSessionId::new("lb-session-a"),
        )
        .unwrap();
    store
        .finish(
            &a,
            ExecutionTerminal {
                outcome: TerminalOutcome::Completed,
                exit_code: Some(0),
                signal: None,
                output_refs: vec!["lb-output-a".into()],
                error_code: None,
                completed_at_ms: unix_time_ms(),
            },
        )
        .unwrap();
    let b = store
        .start(
            TaskId::new("direct-b"),
            PublicSessionId::new("lb-session-b"),
        )
        .unwrap();
    store
        .finish(
            &b,
            ExecutionTerminal {
                outcome: TerminalOutcome::TimedOut,
                exit_code: None,
                signal: None,
                output_refs: vec!["lb-output-b".into()],
                error_code: Some("ProcessTimedOut".into()),
                completed_at_ms: unix_time_ms(),
            },
        )
        .unwrap();
    let owned_terminal = store.latest_terminal_for_task(&TaskId::new("workflow-a"));
    let data = latest_registry_activity(None, owned_terminal.as_ref()).unwrap();
    assert_eq!(data["task_id"], "workflow-a");
    assert_eq!(data["session_id"], "lb-session-a");
    cleanup_test_directory(&workspace);
}

#[test]
fn task_control_get_reads_durable_terminal_without_private_session() {
    let workspace = temp_workspace();
    let path = workspace.join("durable-command-state.json");
    {
        let store = ExecutionRegistry::open_at(path.clone()).unwrap();
        let execution = store
            .start(
                TaskId::new("task-durable"),
                PublicSessionId::new("lb-session-durable"),
            )
            .unwrap();
        store
            .finish(
                &execution,
                ExecutionTerminal {
                    outcome: TerminalOutcome::TimedOut,
                    exit_code: Some(124),
                    signal: Some("TERM".to_string()),
                    output_refs: vec!["lb-output-durable".to_string()],
                    error_code: Some("ProcessTimedOut".to_string()),
                    completed_at_ms: unix_time_ms(),
                },
            )
            .unwrap();
    }

    // Reopen from disk: there is deliberately no private runtime/session object here.
    let reopened = ExecutionRegistry::open_at(path).unwrap();
    let data = merge_control_plane_activity(
        json!({"state":"idle"}),
        &TaskRegistry::default(),
        &reopened,
        &Scheduler::default(),
    );
    let terminal = &data["last_activity"];
    assert_eq!(terminal["task_id"], "task-durable");
    assert_eq!(terminal["session_id"], "lb-session-durable");
    assert_eq!(terminal["outcome"], "timed_out");
    assert_eq!(terminal["exit_code"], 124);
    assert_eq!(terminal["output_refs"][0], "lb-output-durable");
    assert_eq!(terminal["error_code"], "ProcessTimedOut");
    cleanup_test_directory(&workspace);
}

#[test]
fn completed_foreground_task_restores_detached_execution_projection() {
    let workspace = temp_workspace();
    let executions =
        ExecutionRegistry::open_at(workspace.join("projection-executions.json")).unwrap();
    let execution_a = executions
        .start(TaskId::new("task-a"), PublicSessionId::new("session-a"))
        .unwrap();
    let tasks = TaskRegistry::default();
    let owner = McpSessionId::new("mcp-b");
    let task_b = tasks.queue(
        owner.clone(),
        RequestKey::new(owner, RpcRequestId::Number(2)),
        TaskKind::ReadFile,
        SafeTaskSummary::from_untrusted("read file"),
    );
    tasks.mark_running(&task_b).unwrap();

    let base = json!({"state":"idle","current_workflow":null});
    let scheduler = Scheduler::default();
    let foreground =
        merge_control_plane_activity(base.clone(), &tasks, &executions, &scheduler);
    assert_eq!(
        foreground["current_activity"]["task_id"],
        task_b.to_string()
    );
    assert_eq!(foreground["current_activity"]["kind"], "read");

    tasks.finish(&task_b, TerminalOutcome::Completed).unwrap();
    let restored = merge_control_plane_activity(base, &tasks, &executions, &scheduler);
    assert_eq!(
        restored["current_activity"]["execution_id"],
        execution_a.to_string()
    );
    assert_eq!(restored["current_activity"]["state"], "running");
    assert!(restored.get("current_command").is_none());
    cleanup_test_directory(&workspace);
}

#[test]
fn current_task_projection_is_a_read_only_task_registry_view() {
    let tasks = TaskRegistry::default();
    let projection = CurrentTaskProjection::new(tasks.clone(), None);
    let initial = projection.timing_snapshot();
    assert_eq!(initial.status, CurrentTaskStatus::Idle);
    assert_eq!(initial.elapsed_ms, None);
    assert_eq!(initial.last_tool, None);

    let owner = McpSessionId::new("projection-owner");
    let task_id = tasks.queue(
        owner.clone(),
        RequestKey::new(owner, RpcRequestId::Number(1)),
        TaskKind::ModifyFile,
        SafeTaskSummary::from_untrusted("write probe.txt"),
    );
    assert_eq!(projection.snapshot(), CurrentTaskStatus::Idle);
    tasks.mark_running(&task_id).unwrap();
    assert!(matches!(
        projection.snapshot(),
        CurrentTaskStatus::Active(_)
    ));
    tasks.finish(&task_id, TerminalOutcome::Completed).unwrap();
    let finished = projection.timing_snapshot();
    assert_eq!(finished.status, CurrentTaskStatus::Idle);
    assert_eq!(finished.elapsed_ms, None);
    assert_eq!(
        finished.last_tool.as_ref().map(|tool| tool.kind),
        Some(TaskKind::ModifyFile)
    );
}

#[test]
fn r1_same_rpc_id_in_distinct_sessions_has_isolated_cancellation() {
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
    let session_a = initialize(pep.port(), 801).session.expect("session A");
    let session_b = initialize(pep.port(), 802).session.expect("session B");
    for session in [&session_a, &session_b] {
        assert_eq!(
            post(
                pep.port(),
                Some(session),
                &json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
            )
            .status,
            202
        );
    }

    let port = pep.port();
    let call_session_a = session_a.clone();
    let call_a = thread::spawn(move || {
        post_with_read_timeout(
            port,
            Some(&call_session_a),
            &json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"tools/call",
                "params":{
                    "name":"exec_command",
                    "arguments":{
                        "command":"Start-Sleep -Seconds 10",
                        "shell":"windows_powershell",
                        "yield_time_ms":10000,
                        "timeout_ms":120000,
                        "max_output_bytes":4096
                    }
                }
            }),
            Duration::from_secs(150),
        )
    });
    assert_eventually("session A never ran", Duration::from_secs(3), || {
        matches!(
            pep.current_task_projection().latest_snapshot(),
            CurrentTaskStatus::Active(ref task) if task.state == TaskExecutionState::Running
        )
    });

    let call_session_b = session_b.clone();
    let call_b = thread::spawn(move || {
        post_with_read_timeout(
            port,
            Some(&call_session_b),
            &json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"tools/call",
                "params":{
                    "name":"exec_command",
                    "arguments":{
                        "command":"Write-Output SESSION_B_SURVIVED",
                        "shell":"windows_powershell",
                        "yield_time_ms":0,
                        "timeout_ms":120000,
                        "max_output_bytes":4096
                    }
                }
            }),
            Duration::from_secs(150),
        )
    });
    thread::sleep(Duration::from_millis(100));

    let cancelled = post(
        pep.port(),
        Some(&session_a),
        &json!({
            "jsonrpc":"2.0",
            "method":"notifications/cancelled",
            "params":{"requestId":1,"reason":"R1 isolation test"}
        }),
    );
    assert_eq!(cancelled.status, 202);
    let result_a = call_a.join().expect("session A request");
    assert_eq!(
        result_a.body["result"]["isError"], true,
        "{:#?}",
        result_a.body
    );
    assert!(
        matches!(
            result_a.body["result"]["structuredContent"]["data"]["status"].as_str(),
            Some("cancelled" | "failed")
        ),
        "{:#?}",
        result_a.body
    );
    let result_b = call_b.join().expect("session B request");
    let (result_b, result_b_output) =
        settle_public_command(pep.port(), &session_b, 30_001, result_b);
    assert_eq!(
        result_b.body["result"]["structuredContent"]["data"]["status"], "completed",
        "{:#?}",
        result_b.body
    );
    assert!(
        result_b_output.contains("SESSION_B_SURVIVED"),
        "{:#?}",
        result_b.body
    );

    let mut coding = pep.stop().expect("PEP stop after R1 isolation test");
    coding.stop().expect("MCP stop after R1 isolation test");
    assert_eq!(coding.active_processes().unwrap(), 0);
    drop(coding);
    cleanup_test_directory(&workspace);
}

#[test]
fn r1_task_control_cancel_never_cancels_another_session_request() {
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
    let session_a = initialize(pep.port(), 811).session.expect("session A");
    let session_b = initialize(pep.port(), 812).session.expect("session B");
    for session in [&session_a, &session_b] {
        assert_eq!(
            post(
                pep.port(),
                Some(session),
                &json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
            )
            .status,
            202
        );
    }

    let port = pep.port();
    let call_session_a = session_a.clone();
    let call_a = thread::spawn(move || {
        post_with_read_timeout(
            port,
            Some(&call_session_a),
            &json!({
                "jsonrpc":"2.0","id":7,"method":"tools/call",
                "params":{
                    "name":"exec_command",
                    "arguments":{
                        "command":"Start-Sleep -Seconds 10",
                        "shell":"windows_powershell",
                        "yield_time_ms":10000,
                        "timeout_ms":120000,
                        "max_output_bytes":4096
                    }
                }
            }),
            Duration::from_secs(150),
        )
    });
    let running_deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(
        pep.current_task_projection().latest_snapshot(),
        CurrentTaskStatus::Active(ref task) if task.state == TaskExecutionState::Running
    ) {
        assert!(Instant::now() < running_deadline, "session A never ran");
        thread::sleep(Duration::from_millis(10));
    }

    let call_session_b = session_b.clone();
    let call_b = thread::spawn(move || {
        post_with_read_timeout(
            port,
            Some(&call_session_b),
            &json!({
                "jsonrpc":"2.0","id":7,"method":"tools/call",
                "params":{
                    "name":"exec_command",
                    "arguments":{
                        "command":"Write-Output SESSION_B_NOT_CANCELLED",
                        "shell":"windows_powershell",
                        "yield_time_ms":0,
                        "timeout_ms":120000,
                        "max_output_bytes":4096
                    }
                }
            }),
            Duration::from_secs(150),
        )
    });
    assert_eventually(
        "session B did not enter Work FIFO",
        Duration::from_secs(3),
        || {
            let scheduler = pep.control_plane.scheduler().snapshot();
            scheduler.work_running == 1 && scheduler.work_queued == 1
        },
    );
    let queued = pep.control_plane.scheduler().snapshot();
    assert_eq!(queued.work_running, 1);
    assert_eq!(queued.work_queued, 1, "session B did not enter Work FIFO");

    let cancel = public_tool_call(
        pep.port(),
        &session_a,
        8,
        "task_control",
        json!({"action":"cancel"}),
    );
    assert_eq!(
        cancel.body["result"]["structuredContent"]["data"]["cancelled_requests"], 1,
        "{:#?}",
        cancel.body
    );
    let result_a = call_a.join().expect("session A request");
    assert_eq!(
        result_a.body["result"]["isError"], true,
        "{:#?}",
        result_a.body
    );
    let result_b = call_b.join().expect("session B request");
    let (result_b, result_b_output) =
        settle_public_command(pep.port(), &session_b, 30_101, result_b);
    assert_eq!(
        result_b.body["result"]["structuredContent"]["data"]["status"], "completed",
        "{:#?}",
        result_b.body
    );
    assert!(
        result_b_output.contains("SESSION_B_NOT_CANCELLED"),
        "{:#?}",
        result_b.body
    );

    let mut coding = pep.stop().expect("PEP stop after task isolation test");
    coding.stop().expect("MCP stop after task isolation test");
    assert_eq!(coding.active_processes().unwrap(), 0);
    drop(coding);
    cleanup_test_directory(&workspace);
}

#[test]
fn cancellation_reaches_actual_upstream_while_tool_call_is_running() {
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
    let initialized = initialize(pep.port(), 20);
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
    let call = thread::spawn(move || {
        post(
            port,
            Some(&call_session),
            &json!({
                "jsonrpc":"2.0",
                "id":"cancel-me",
                "method":"tools/call",
                "params":{
                    "name":"exec_command",
                    "arguments":{
                        "command":"Start-Sleep -Seconds 10",
                        "shell":"windows_powershell",
                        "yield_time_ms":10000,
                        "timeout_ms":20000,
                        "max_output_bytes":4096,
                        "verbosity":"summary"
                    }
                }
            }),
        )
    });

    let running_deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if matches!(
            pep.current_task_projection().snapshot(),
            CurrentTaskStatus::Active(ref task)
                if task.state == crate::state::TaskExecutionState::Running
        ) {
            break;
        }
        assert!(
            std::time::Instant::now() < running_deadline,
            "tool call never projected Running"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let cancel_started = std::time::Instant::now();
    let cancelled = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0",
            "method":"notifications/cancelled",
            "params":{"requestId":"cancel-me","reason":"LB-009 deterministic cancellation test"}
        }),
    );
    assert_eq!(cancelled.status, 202);
    assert!(
        cancel_started.elapsed() < Duration::from_secs(2),
        "cancellation transport was blocked"
    );

    let call_result = call.join().expect("tools/call client thread");
    let cancellation_settle_elapsed = cancel_started.elapsed();
    assert!(
        cancellation_settle_elapsed < Duration::from_secs(25),
        "upstream cancellation did not settle within 25 seconds; elapsed_ms={}",
        cancellation_settle_elapsed.as_millis()
    );
    assert!(
        call_result.body.get("result").is_some() || call_result.body.get("error").is_some(),
        "cancelled tools/call must terminate with a JSON-RPC response: {}",
        call_result.body
    );
    let presentation_deadline = std::time::Instant::now() + Duration::from_secs(1);
    while pep.current_task_projection().snapshot() != CurrentTaskStatus::Idle {
        assert!(
            std::time::Instant::now() < presentation_deadline,
            "cancelled tool remained visible beyond the bounded presentation window"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let mut coding = pep.stop().expect("PEP stop after cancellation");
    coding.stop().expect("MCP Job stop after cancellation");
    assert_eq!(coding.active_processes().unwrap(), 0);
    drop(coding);
    cleanup_test_directory(&workspace);
}

#[test]
fn command_control_kill_is_not_blocked_by_unrelated_foreground_work() {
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
    let owner = initialize(pep.port(), 340).session.expect("owner session");
    let worker = initialize(pep.port(), 341).session.expect("worker session");
    for session in [&owner, &worker] {
        assert_eq!(
            post(
                pep.port(),
                Some(session),
                &json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
            )
            .status,
            202
        );
    }

    let detached = public_tool_call(
        pep.port(),
        &owner,
        342,
        "exec_command",
        json!({
            "command":"Start-Sleep -Seconds 10",
            "shell":"windows_powershell",
            "yield_time_ms":0,
            "timeout_ms":20000,
            "max_output_bytes":4096
        }),
    );
    assert_eq!(
        detached.body["result"]["structuredContent"]["data"]["status"], "running",
        "{:#?}",
        detached.body
    );
    let public_session = detached.body["result"]["structuredContent"]["data"]["session_id"]
        .as_str()
        .expect("detached public session")
        .to_string();

    let port = pep.port();
    let worker_session = worker.clone();
    let foreground = thread::spawn(move || {
        post(
            port,
            Some(&worker_session),
            &json!({
                "jsonrpc":"2.0","id":343,"method":"tools/call",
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
        )
    });
    assert_eventually(
        "foreground work never acquired its explicit scheduler slot",
        Duration::from_secs(3),
        || pep.control_plane.scheduler().snapshot().work_running == 1,
    );

    let poll_started = Instant::now();
    let polled = public_tool_call(
        pep.port(),
        &owner,
        344,
        "command_control",
        json!({"action":"poll","session_id":public_session,"wait_ms":0}),
    );
    assert!(
        poll_started.elapsed() < Duration::from_secs(2),
        "command_control poll waited behind unrelated Work"
    );
    assert_eq!(
        polled.body["result"]["structuredContent"]["data"]["status"], "running",
        "{:#?}",
        polled.body
    );

    let kill_started = Instant::now();
    let mut killed = public_tool_call(
        pep.port(),
        &owner,
        345,
        "command_control",
        json!({"action":"kill","session_id":public_session,"signal":"KILL","wait_ms":1000}),
    );
    assert!(
        kill_started.elapsed() < Duration::from_millis(2_500),
        "command_control kill waited behind unrelated Work"
    );
    if killed.body["result"]["structuredContent"]["error"]["code"] == "OperationTimedOut" {
        killed = poll_public_command_to_terminal(
            pep.port(),
            &owner,
            34501,
            &public_session,
            Duration::from_secs(30),
        );
    }
    assert_eq!(
        killed.body["result"]["structuredContent"]["data"]["status"], "cancelled",
        "{:#?}",
        killed.body
    );

    let replay = public_tool_call(
        pep.port(),
        &owner,
        346,
        "command_control",
        json!({"action":"poll","session_id":public_session,"wait_ms":0}),
    );
    assert_eq!(
        replay.body["result"]["structuredContent"]["data"]["status"], "cancelled",
        "{:#?}",
        replay.body
    );

    let cancel_worker = public_tool_call(
        pep.port(),
        &worker,
        347,
        "task_control",
        json!({"action":"cancel"}),
    );
    assert_eq!(
        cancel_worker.body["result"]["structuredContent"]["data"]["cancelled_requests"], 1,
        "{:#?}",
        cancel_worker.body
    );
    let foreground = foreground.join().expect("foreground worker response");
    assert_tool_error(&foreground, "ProcessCancelled");

    let mut coding = pep.stop().expect("PEP stop after control-lane test");
    coding.stop().expect("MCP stop after control-lane test");
    assert_eq!(coding.active_processes().unwrap(), 0);
    drop(coding);
    cleanup_test_directory(&workspace);
}
