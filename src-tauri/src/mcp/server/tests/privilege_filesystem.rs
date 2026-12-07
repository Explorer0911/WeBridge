use std::time::{SystemTime, UNIX_EPOCH};

use super::privilege::FakePrivilegedExecution;
use super::*;

#[test]
fn filesystem_escalates_only_after_elevated_authority_converges() {
    let root = repo_root();
    let workspace = temp_workspace();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let outside =
        std::env::temp_dir().join(format!("lb43-fs-outside-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&outside).unwrap();
    let outside_file = outside.join("outside.txt");
    fs::write(&outside_file, b"outside").unwrap();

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
    let fake = Arc::new(FakePrivilegedExecution::active());
    let privileged: Arc<dyn PrivilegedExecution> = fake.clone();
    let pep = PolicyEnforcementRuntime::start_with_privilege(
        coding,
        policy(&root),
        PermissionMode::Full,
        privileged,
    )
    .expect("PEP with schema43 filesystem route ready");

    let full_session = initialize(pep.port(), 4300).session.unwrap();
    let full_denied = public_tool_call(
        pep.port(),
        &full_session,
        4301,
        "filesystem",
        json!({"action":"read","path":outside_file.to_string_lossy()}),
    );
    assert_tool_error(&full_denied, "WorkspaceDenied");
    assert_eq!(fake.structured_filesystem_count(), 0);

    pep.set_simulated_permission_for_test(PermissionMode::Elevated);
    fake.set_state(PrivilegeState::AwaitingUac);
    let elevated_session = initialize(pep.port(), 4302).session.unwrap();
    let awaiting = public_tool_call(
        pep.port(),
        &elevated_session,
        4303,
        "filesystem",
        json!({"action":"read","path":outside_file.to_string_lossy()}),
    );
    assert_tool_error(&awaiting, "WorkspaceDenied");
    assert_eq!(fake.structured_filesystem_count(), 0);

    fake.set_state(PrivilegeState::Active {
        broker_generation: crate::state::GenerationId::new(78),
    });
    let elevated = public_tool_call(
        pep.port(),
        &elevated_session,
        4304,
        "filesystem",
        json!({"action":"read","path":outside_file.to_string_lossy(),"max_bytes":4096}),
    );
    assert_eq!(
        elevated.body["result"]["isError"], false,
        "{:#?}",
        elevated.body
    );
    assert_eq!(
        fake.structured_filesystem_count(),
        1,
        "converged Elevated filesystem must route through the administrator Broker"
    );
    for (request_id, arguments) in [
        (
            43041,
            json!({
                "action":"write",
                "path":outside.join("written.txt").to_string_lossy(),
                "content":"must-not-be-written"
            }),
        ),
        (
            43042,
            json!({"action":"delete","path":outside_file.to_string_lossy()}),
        ),
    ] {
        let mutation = public_tool_call(
            pep.port(),
            &elevated_session,
            request_id,
            "filesystem",
            arguments,
        );
        assert_eq!(
            mutation.body["result"]["isError"], false,
            "{:#?}",
            mutation.body
        );
    }
    assert!(!outside.join("written.txt").exists());
    assert!(outside_file.exists());
    assert_eq!(fake.structured_filesystem_count(), 3);

    let inside = public_tool_call(
        pep.port(),
        &elevated_session,
        4305,
        "filesystem",
        json!({"action":"read","path":"probe.txt"}),
    );
    assert_eq!(
        inside.body["result"]["isError"], false,
        "{:#?}",
        inside.body
    );
    assert_eq!(
        inside.body["result"]["structuredContent"]["data"]["content"],
        "LB43_FAKE_ADMIN"
    );
    assert_eq!(
        fake.structured_filesystem_count(),
        4,
        "converged Elevated authority owns workspace-contained structured paths too"
    );

    let control_plane = public_tool_call(
        pep.port(),
        &elevated_session,
        4306,
        "filesystem",
        json!({"action":"delete","path":"C:\\ProgramData\\GeminiBridge\\settings.json"}),
    );
    assert_tool_error(&control_plane, "PolicyDenied");
    assert_eq!(fake.structured_filesystem_count(), 4);

    let mut coding = pep
        .stop()
        .expect("PEP stop after schema43 filesystem routing");
    coding
        .stop()
        .expect("MCP stop after schema43 filesystem routing");
    drop(coding);
    cleanup_test_directory(&workspace);
    let _ = fs::remove_dir_all(outside);
}

#[test]
fn typed_administrator_process_shell_and_filesystem_routes_are_broker_only() {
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
    let fake = Arc::new(FakePrivilegedExecution::active());
    fake.complete.store(true, Ordering::Release);
    let privileged: Arc<dyn PrivilegedExecution> = fake.clone();
    let pep = PolicyEnforcementRuntime::start_with_privilege(
        coding,
        policy(&root),
        PermissionMode::Elevated,
        privileged,
    )
    .expect("PEP with typed administrator route ready");
    let initialized = initialize(pep.port(), 500);
    let session = initialized.session.expect("downstream MCP session");

    let tools = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":501,"method":"tools/list","params":{}}),
    );
    let schema = &tools.body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "elevated_exec")
        .unwrap()["inputSchema"];
    assert_eq!(schema["type"], "object");
    assert!(schema.get("oneOf").is_none());
    assert_eq!(
        schema["properties"]["operation"]["enum"],
        json!(["process", "shell", "filesystem"])
    );
    for property in [
        "program",
        "shell",
        "action",
        "path",
        "timeout_ms",
        "max_output_bytes",
    ] {
        assert!(
            schema["properties"][property].is_object(),
            "elevated_exec schema lost {property}"
        );
    }
    let output_schema = &tools.body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "elevated_exec")
        .unwrap()["outputSchema"];
    let execution_schema = &output_schema["oneOf"][1]["properties"];
    for property in [
        "stdout",
        "stderr",
        "stdout_truncated",
        "stderr_truncated",
        "output_refs",
    ] {
        assert!(
            execution_schema[property].is_object(),
            "elevated_exec output schema lost {property}"
        );
    }

    let reviewed_program = crate::execution::policy::reviewed_elevated_program()
        .expect("trusted System32 diagnostic exists")
        .to_string_lossy()
        .into_owned();
    let process = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":502,"method":"tools/call",
            "params":{"name":"elevated_exec","arguments":{
                "operation":"process","program":reviewed_program,"args":["/user"],
                "workdir":null,"timeout_ms":1000,"max_output_bytes":4096
            }}
        }),
    );
    assert_eq!(
        process.body["result"]["structuredContent"]["outcome"],
        "completed"
    );
    assert_eq!(
        process.body["result"]["structuredContent"]["stdout"],
        "LB012_FAKE_PRIVILEGED_OK"
    );
    assert_eq!(
        process.body["result"]["structuredContent"]["stderr"],
        "LB012_FAKE_PRIVILEGED_ERR"
    );
    assert_eq!(fake.start_count(), 1);

    let shell = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":503,"method":"tools/call",
            "params":{"name":"elevated_exec","arguments":{
                "operation":"shell","shell":"cmd","command":"whoami /user",
                "workdir":"C:\\Windows\\Temp","timeout_ms":1000,"max_output_bytes":4096
            }}
        }),
    );
    assert_eq!(
        shell.body["result"]["structuredContent"]["outcome"],
        "completed"
    );
    assert_eq!(fake.start_count(), 2);

    let shell_path_denied = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":504,"method":"tools/call",
            "params":{"name":"elevated_exec","arguments":{
                "operation":"process","program":"C:\\Windows\\System32\\cmd.exe",
                "args":["/c","whoami"],"workdir":null,
                "timeout_ms":1000,"max_output_bytes":4096
            }}
        }),
    );
    assert_tool_error(&shell_path_denied, "ElevatedOperationNotReviewed");
    assert_eq!(fake.start_count(), 2);

    let opaque_helper = std::env::current_exe().expect("test helper executable");
    let opaque_helper_denied = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":5041,"method":"tools/call",
            "params":{"name":"elevated_exec","arguments":{
                "operation":"process","program":opaque_helper.to_string_lossy(),
                "args":[],"workdir":null,"timeout_ms":1000,"max_output_bytes":4096
            }}
        }),
    );
    assert_tool_error(&opaque_helper_denied, "ElevatedOperationNotReviewed");
    assert_eq!(
        fake.start_count(),
        2,
        "opaque administrator helper must be denied before Broker dispatch"
    );

    let filesystem = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":505,"method":"tools/call",
            "params":{"name":"elevated_exec","arguments":{
                "operation":"filesystem","action":"read_file","path":"C:\\Windows\\win.ini",
                "destination":null,"content_base64":null,"recursive":false
            }}
        }),
    );
    assert_eq!(
        filesystem.body["result"]["structuredContent"]["operation"],
        "filesystem"
    );
    assert_eq!(
        filesystem.body["result"]["structuredContent"]["result"]["path"],
        "C:\\Windows\\win.ini"
    );
    assert_eq!(
        fake.start_count(),
        2,
        "filesystem incorrectly used process execution"
    );

    let control_plane_denied = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":506,"method":"tools/call",
            "params":{"name":"elevated_exec","arguments":{
                "operation":"filesystem","action":"delete","path":"C:\\ProgramData\\GeminiBridge",
                "destination":null,"content_base64":null,"recursive":true
            }}
        }),
    );
    assert_tool_error(&control_plane_denied, "ElevatedOperationNotReviewed");
    assert_eq!(fake.start_count(), 2);

    let retained = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":507,"method":"tools/call",
            "params":{"name":"elevated_exec","arguments":{
                "operation":"process","program":reviewed_program,"args":["/user"],
                "workdir":null,"timeout_ms":1000,"max_output_bytes":20000
            }}
        }),
    );
    let retained_data = &retained.body["result"]["structuredContent"];
    assert_eq!(retained_data["stdout"].as_str().unwrap().len(), 8 * 1024);
    assert_eq!(retained_data["stderr"].as_str().unwrap().len(), 8 * 1024);
    assert_eq!(retained_data["stdout_truncated"], true);
    assert_eq!(retained_data["stderr_truncated"], true);
    let stdout_ref = retained_data["output_refs"]["stdout"].as_str().unwrap();
    let stderr_ref = retained_data["output_refs"]["stderr"].as_str().unwrap();
    assert!(stdout_ref.starts_with("lb-output-"));
    assert!(stderr_ref.starts_with("lb-output-"));
    let stdout_page = public_tool_call(
        pep.port(),
        &session,
        508,
        "command_control",
        json!({"action":"read","output_ref":stdout_ref,"stream":"stdout","offset":0,"limit":20000}),
    );
    assert_eq!(
        stdout_page.body["result"]["structuredContent"]["data"]["content"]
            .as_str()
            .unwrap()
            .len(),
        9_000
    );
    let stderr_page = public_tool_call(
        pep.port(),
        &session,
        509,
        "command_control",
        json!({"action":"read","output_ref":stderr_ref,"stream":"stderr","offset":0,"limit":20000}),
    );
    assert_eq!(
        stderr_page.body["result"]["structuredContent"]["data"]["content"]
            .as_str()
            .unwrap()
            .len(),
        9_000
    );
    assert_eq!(fake.start_count(), 3);

    let mut coding = pep
        .stop()
        .expect("PEP stop after typed administrator routing");
    coding
        .stop()
        .expect("MCP stop after typed administrator routing");
    drop(coding);
    cleanup_test_directory(&workspace);
}
