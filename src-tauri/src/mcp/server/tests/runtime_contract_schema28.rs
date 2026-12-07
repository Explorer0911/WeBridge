use super::*;

#[test]
fn schema28_public_runtime_behavior_is_real_end_to_end() {
    use base64::Engine as _;

    let workspace = temp_workspace();
    let nested_project = workspace.join("NestedProject");
    fs::create_dir_all(nested_project.join("src")).unwrap();
    let git_init = std::process::Command::new("git")
        .arg("init")
        .arg("--quiet")
        .current_dir(&nested_project)
        .status()
        .expect("git is available for nested-project schema30 fixture");
    assert!(git_init.success());
    for arguments in [
        &["config", "user.email", "webridge-test@example.invalid"][..],
        &["config", "user.name", "WeBridge Test"][..],
    ] {
        assert!(
            std::process::Command::new("git")
                .args(arguments)
                .current_dir(&nested_project)
                .status()
                .unwrap()
                .success()
        );
    }
    fs::write(nested_project.join("AGENTS.md"), b"before\n").unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["add", "AGENTS.md"])
            .current_dir(&nested_project)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        std::process::Command::new("git")
            .args(["commit", "--quiet", "-m", "fixture"])
            .current_dir(&nested_project)
            .status()
            .unwrap()
            .success()
    );
    fs::write(nested_project.join("AGENTS.md"), b"after\n").unwrap();
    fs::write(
        workspace.join("range.txt"),
        b"line1\nline2\nline3\nline4\nline5\nline6\n",
    )
    .unwrap();
    image::RgbaImage::from_pixel(1024, 1024, image::Rgba([19, 37, 53, 255]))
        .save(workspace.join("large.png"))
        .unwrap();
    let module_root = workspace.join("modules");
    let module_dir = module_root.join("Invoke-LbGen14Auto");
    fs::create_dir_all(&module_dir).unwrap();
    fs::write(
        module_dir.join("Invoke-LbGen14Auto.psm1"),
        b"function Invoke-LbGen14Auto { Write-Output 'LB_GEN14_MODULE_AUTOLOAD_SENTINEL' }; Export-ModuleMember -Function Invoke-LbGen14Auto\n",
    )
    .unwrap();

    let fixture = PublicRuntimeFixture::start_in(workspace.clone(), PermissionMode::Full);
    let pep = fixture.runtime();
    let initialized = initialize(pep.port(), 700);
    assert_eq!(
        initialized.body["result"]["capabilities"]["tools"]["listChanged"], true,
        "schema39 must explicitly advertise tool-schema change capability: {:#?}",
        initialized.body
    );
    assert!(
        initialized.body["result"]["serverInfo"]["version"]
            .as_str()
            .is_some_and(|value| value.ends_with(&format!("+api{AGENT_API_REVISION}"))),
        "serverInfo version must track the current WeBridge API revision and invalidate stale downstream metadata: {:#?}",
        initialized.body
    );
    let session = initialized.session.expect("schema28 downstream session");
    let first_refresh = get_sse(pep.port(), &session);
    assert_eq!(
        first_refresh.status, 200,
        "schema39 first GET did not deliver refresh"
    );
    assert_eq!(first_refresh.session.as_deref(), Some(session.as_str()));
    assert_eq!(
        first_refresh.content_type.as_deref(),
        Some("text/event-stream")
    );
    let first_refresh_body = String::from_utf8(first_refresh.body).unwrap();
    assert!(
        first_refresh_body.contains("event: message")
            && first_refresh_body.contains("notifications/tools/list_changed"),
        "schema39 refresh event missing: {first_refresh_body}"
    );
    let second_refresh = get_sse(pep.port(), &session);
    assert_eq!(
        second_refresh.status, 204,
        "schema39 refresh was not one-shot"
    );
    assert!(second_refresh.body.is_empty());
    assert_eq!(
        post(
            pep.port(),
            Some(&session),
            &json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
        )
        .status,
        202
    );
    let post_refresh_tools = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":686,"method":"tools/list","params":{}}),
    );
    assert_eq!(post_refresh_tools.status, 200);
    assert!(post_refresh_tools.body["result"]["tools"].is_array());

    let provenance =
        public_tool_call(pep.port(), &session, 687, "workspace_context", json!({}));
    assert_eq!(
        provenance.body["result"]["structuredContent"]["data"]["facade_revision"],
        AGENT_API_REVISION,
        "fresh serving instance did not identify the current WeBridge facade revision: {:#?}",
        provenance.body
    );
    let first_turn = &provenance.body["result"]["structuredContent"]["data"];
    for field in [
        "project_name",
        "project_type",
        "project_version",
        "git_branch",
        "git_dirty",
        "git_changed_count",
        "package_manager",
        "build_system",
        "test_system",
        "runtime_availability",
        "trusted_shells",
        "current_task",
    ] {
        assert!(
            first_turn.get(field).is_some(),
            "schema39 first-turn context lost {field}: {first_turn:#?}"
        );
    }
    let served_tools = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":688,"method":"tools/list","params":{}}),
    );
    let served_agent = served_tools.body["result"]["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == "agent_workflow"))
        .expect("fresh serving instance exposes agent_workflow");
    assert!(served_agent["inputSchema"]["properties"]["path"].is_object());
    assert_eq!(
        served_agent["inputSchema"]["properties"]["adoption_token"]["type"],
        "string"
    );
    assert_eq!(
        served_agent["inputSchema"]["properties"]["adoption_token"]["minLength"],
        1
    );
    assert_eq!(served_agent["outputSchema"]["type"], "object");
    assert_eq!(
        served_agent["outputSchema"]["properties"]["ok"]["type"],
        "boolean"
    );
    let agent_data_schema = served_agent["outputSchema"]["properties"]["data"]["anyOf"]
        .as_array()
        .and_then(|branches| branches.iter().find(|branch| branch["type"] == "object"))
        .expect("agent_workflow nullable data keeps an object domain branch");
    assert_eq!(agent_data_schema["properties"]["state"]["type"], "string");
    assert!(
        served_agent["outputSchema"]["properties"]["error"]["anyOf"]
            .as_array()
            .is_some_and(|branches| branches.iter().any(|branch| branch["type"] == "object")),
        "agent_workflow nullable error must retain a typed object branch"
    );
    let served_command_control = served_tools.body["result"]["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == "command_control"))
        .expect("fresh serving instance exposes command_control");
    assert_eq!(served_command_control["inputSchema"]["type"], "object");
    assert!(served_command_control["inputSchema"].get("oneOf").is_none());
    assert_eq!(
        served_command_control["inputSchema"]["properties"]["action"]["enum"],
        json!(["adopt", "poll", "read", "write", "kill"])
    );
    assert!(
        first_turn["capabilities"].get("actions").is_none(),
        "workspace_context must not publish a second action catalog"
    );
    for property in [
        "session_id",
        "output_ref",
        "chars",
        "signal",
        "wait_ms",
        "stream",
        "offset",
        "limit",
    ] {
        assert!(
            served_command_control["inputSchema"]["properties"][property].is_object(),
            "served command_control schema lost {property}"
        );
    }
    let served_task_control = served_tools.body["result"]["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == "task_control"))
        .expect("fresh serving instance exposes task_control");
    assert_eq!(
        served_task_control["inputSchema"]["properties"]["action"]["enum"],
        json!(["list", "get", "cancel"])
    );

    let served_document = served_tools.body["result"]["tools"]
        .as_array()
        .and_then(|tools| {
            tools
                .iter()
                .find(|tool| tool["name"] == "document_workflow")
        })
        .expect("fresh serving instance exposes document_workflow");
    assert_eq!(
        served_document["inputSchema"]["properties"]["action"]["enum"],
        json!(["inspect", "search", "create", "edit", "convert", "rebuild"])
    );
    assert_eq!(
        served_document["inputSchema"]["properties"]["expected_sha256"]["minLength"],
        64
    );
    assert_eq!(
        served_document["inputSchema"]["properties"]["edits"]["items"]["properties"]["operation"]
            ["enum"],
        json!(["replace", "insert_before", "insert_after", "delete"])
    );
    let served_git = served_tools.body["result"]["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == "git_workflow"))
        .expect("fresh serving instance exposes git_workflow");
    assert!(
        served_git["inputSchema"]["properties"]["path"]["description"]
            .as_str()
            .is_some_and(|value| value.contains("Required for blame"))
    );
    assert!(served_git["inputSchema"]["properties"]["include_patch"].is_object());

    let served_elevated = served_tools.body["result"]["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == "elevated_exec"))
        .expect("fresh serving instance exposes elevated_exec");
    assert_eq!(served_elevated["inputSchema"]["type"], "object");
    assert!(served_elevated["inputSchema"].get("oneOf").is_none());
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
            served_elevated["inputSchema"]["properties"][property].is_object(),
            "served elevated_exec schema lost {property}"
        );
    }
    let invalid_control = public_tool_call(
        pep.port(),
        &session,
        6881,
        "command_control",
        json!({"action":"read","output_ref":"lb-output-missing","session_id":"lb-session-cross-action"}),
    );
    assert_eq!(
        invalid_control.body["result"]["structuredContent"]["error"]["code"], "InvalidArgument",
        "cross-action command_control fields were not rejected: {:#?}",
        invalid_control.body
    );
    let missing_output = public_tool_call(
        pep.port(),
        &session,
        68811,
        "command_control",
        json!({"action":"read","output_ref":"lb-output-missing","stream":"stdout"}),
    );
    assert_eq!(
        missing_output.body["result"]["structuredContent"]["error"]["code"], "OutputNotFound",
        "an output handle lookup must not be classified as a command Session failure: {:#?}",
        missing_output.body
    );
    let invalid_git = public_tool_call(
        pep.port(),
        &session,
        6882,
        "git_workflow",
        json!({"action":"status","rev":"HEAD"}),
    );
    assert_eq!(
        invalid_git.body["result"]["structuredContent"]["error"]["code"], "InvalidArgument",
        "cross-action git_workflow fields were not rejected: {:#?}",
        invalid_git.body
    );
    let invalid_document = public_tool_call(
        pep.port(),
        &session,
        6883,
        "document_workflow",
        json!({"action":"rebuild","path":"range.txt","content":"x","source":"range.txt"}),
    );
    assert_eq!(
        invalid_document.body["result"]["structuredContent"]["error"]["code"],
        "InvalidArgument",
        "cross-action document_workflow fields were not rejected: {:#?}",
        invalid_document.body
    );
    let invalid_resume = public_tool_call(
        pep.port(),
        &session,
        6884,
        "agent_workflow",
        json!({"action":"resume","path":"."}),
    );
    assert_eq!(
        invalid_resume.body["result"]["structuredContent"]["error"]["code"], "InvalidArgument",
        "resume accepted fields other than action: {:#?}",
        invalid_resume.body
    );
    let directory_schema = &served_agent["inputSchema"]["properties"]["directory_changes"];
    assert_eq!(directory_schema["type"], "array");
    assert_eq!(
        directory_schema["items"]["properties"]["action"]["enum"],
        json!(["create_directory", "remove_empty_directory"])
    );

    let long_command = public_tool_call(
        pep.port(),
        &session,
        689,
        "exec_command",
        json!({
            "command":"Start-Sleep -Milliseconds 1800; Write-Output LB_GEN18_LONG_DONE",
            "shell":"windows_powershell",
            "yield_time_ms":0,
            "timeout_ms":10000
        }),
    );
    assert_eq!(
        long_command.body["result"]["structuredContent"]["data"]["status"], "running",
        "generation18 lifecycle fixture did not return a public running session: {:#?}",
        long_command.body
    );
    thread::sleep(Duration::from_millis(650));
    assert_eq!(
        pep.current_task_projection().latest_snapshot(),
        CurrentTaskStatus::Idle,
        "foreground Task must finish after exec_command returns"
    );
    assert!(matches!(
        pep.control_plane
            .tasks()
            .latest_terminal()
            .map(|task| task.lifecycle),
        Some(LifecycleState::Terminal(TerminalOutcome::Completed))
    ));
    let detached = pep.task_aggregate_snapshot();
    assert_eq!(detached["current_activity"]["state"], "running");
    assert_eq!(detached["current_activity"]["kind"], "command");
    let lifecycle_deadline = Instant::now() + Duration::from_secs(30);
    while !pep.task_aggregate_snapshot()["current_activity"].is_null() {
        assert!(
            Instant::now() < lifecycle_deadline,
            "detached Execution did not reach a terminal outcome"
        );
        thread::sleep(Duration::from_millis(25));
    }

    let nested_status = public_tool_call(
        pep.port(),
        &session,
        690,
        "git_workflow",
        json!({"action":"status","path":"NestedProject"}),
    );
    assert_eq!(
        nested_status.body["result"]["isError"], false,
        "{:#?}",
        nested_status.body
    );
    let filtered_diff = public_tool_call(
        pep.port(),
        &session,
        6901,
        "git_workflow",
        json!({"action":"diff","path":"NestedProject","paths":["AGENTS.md"]}),
    );
    assert_eq!(
        filtered_diff.body["result"]["isError"], false,
        "{:#?}",
        filtered_diff.body
    );
    assert!(
        filtered_diff.body["result"]["structuredContent"]["data"]["diff"]
            .as_str()
            .is_some_and(|diff| diff.contains("AGENTS.md") && diff.contains("+after")),
        "{:#?}",
        filtered_diff.body
    );
    assert_eq!(
        nested_status.body["result"]["structuredContent"]["data"]["repository_root"],
        "NestedProject"
    );
    let nested_workflow = public_tool_call(
        pep.port(),
        &session,
        691,
        "agent_workflow",
        json!({
            "action":"bugfix",
            "path":"NestedProject/src",
            "commands":[{"command":"cd","shell":"cmd","yield_time_ms":10000}]
        }),
    );
    assert_eq!(
        nested_workflow.body["result"]["isError"], false,
        "{:#?}",
        nested_workflow.body
    );
    let workflow_data = &nested_workflow.body["result"]["structuredContent"]["data"];
    assert_eq!(
        workflow_data["project"]["selected_path"],
        "NestedProject/src"
    );
    assert_eq!(workflow_data["project"]["repository_root"], "NestedProject");
    assert_eq!(
        workflow_data["git_before"]["repository_root"],
        "NestedProject"
    );
    assert_eq!(
        workflow_data["git_after"]["repository_root"],
        "NestedProject"
    );
    let nested_command_output = workflow_data["commands"][0]["output"]
        .as_str()
        .unwrap_or_default()
        .replace('/', "\\");
    assert!(
        nested_command_output
            .to_ascii_lowercase()
            .contains("nestedproject\\src"),
        "default workflow command workdir ignored selected project: {nested_command_output:?}"
    );

    let mkdir = public_tool_call(
        pep.port(),
        &session,
        692,
        "agent_workflow",
        json!({
            "action":"document",
            "directory_changes":[{"action":"create_directory","path":"schema30-dir"}]
        }),
    );
    assert_eq!(mkdir.body["result"]["isError"], false, "{:#?}", mkdir.body);
    assert!(workspace.join("schema30-dir").is_dir());
    let rmdir = public_tool_call(
        pep.port(),
        &session,
        693,
        "agent_workflow",
        json!({
            "action":"document",
            "directory_changes":[{"action":"remove_empty_directory","path":"schema30-dir"}]
        }),
    );
    assert_eq!(rmdir.body["result"]["isError"], false, "{:#?}", rmdir.body);
    assert!(!workspace.join("schema30-dir").exists());

    fs::create_dir(workspace.join("schema30-nonempty")).unwrap();
    fs::write(workspace.join("schema30-nonempty/keep.txt"), b"keep").unwrap();
    let nonempty = public_tool_call(
        pep.port(),
        &session,
        694,
        "agent_workflow",
        json!({
            "action":"document",
            "directory_changes":[{"action":"remove_empty_directory","path":"schema30-nonempty"}]
        }),
    );
    assert_eq!(
        nonempty.body["result"]["structuredContent"]["error"]["code"], "InvalidArgument",
        "{:#?}",
        nonempty.body
    );
    assert!(workspace.join("schema30-nonempty/keep.txt").is_file());
    let cancel_after_failed_workflow = public_tool_call(
        pep.port(),
        &session,
        6945,
        "task_control",
        json!({"action":"cancel"}),
    );
    assert_eq!(
        cancel_after_failed_workflow.body["result"]["structuredContent"]["error"]["code"],
        "NotFound",
        "{:#?}",
        cancel_after_failed_workflow.body
    );
    let escaped_directory = public_tool_call(
        pep.port(),
        &session,
        695,
        "agent_workflow",
        json!({
            "action":"document",
            "directory_changes":[{"action":"create_directory","path":"../escape"}]
        }),
    );
    assert_eq!(
        escaped_directory.body["result"]["structuredContent"]["error"]["code"],
        "WorkspaceDenied",
        "{:#?}",
        escaped_directory.body
    );

    pep.set_simulated_permission_for_test(PermissionMode::Edit);
    let refreshed_full_session = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":6975,"method":"ping","params":{}}),
    );
    assert_eq!(refreshed_full_session.status, 200);
    assert_eq!(refreshed_full_session.body["result"], json!({}));
    let edit_mkdir = public_tool_call(
        pep.port(),
        &session,
        698,
        "agent_workflow",
        json!({
            "action":"document",
            "directory_changes":[{"action":"create_directory","path":"schema30-edit-dir"}]
        }),
    );
    assert_eq!(
        edit_mkdir.body["result"]["isError"], false,
        "{:#?}",
        edit_mkdir.body
    );
    assert!(workspace.join("schema30-edit-dir").is_dir());
    let edit_rmdir = public_tool_call(
        pep.port(),
        &session,
        6981,
        "agent_workflow",
        json!({
            "action":"document",
            "directory_changes":[{"action":"remove_empty_directory","path":"schema30-edit-dir"}]
        }),
    );
    assert_eq!(
        edit_rmdir.body["result"]["isError"], false,
        "{:#?}",
        edit_rmdir.body
    );
    assert!(!workspace.join("schema30-edit-dir").exists());
    pep.set_simulated_permission_for_test(PermissionMode::Full);
    let refreshed_edit_session = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":6977,"method":"ping","params":{}}),
    );
    assert_eq!(refreshed_edit_session.status, 200);
    assert_eq!(refreshed_edit_session.body["result"], json!({}));

    for (id, shell) in [(696u64, "windows_powershell"), (697u64, "auto")] {
        let baseline = public_tool_call(
            pep.port(),
            &session,
            id,
            "exec_command",
            json!({
                "command":"$loc=(Get-Location).Path; $exists=Test-Path -LiteralPath '.'; $count=@(Get-ChildItem -LiteralPath '.').Count; Write-Output ('SCHEMA30_BASELINE '+$exists+' '+$count+' '+$loc)",
                "shell":shell,
                "yield_time_ms":0,
                "timeout_ms":120000
            }),
        );
        let (baseline, output) =
            settle_public_command(pep.port(), &session, 10_000 + id, baseline);
        assert_eq!(
            baseline.body["result"]["isError"], false,
            "shell={shell}: {:#?}",
            baseline.body
        );
        assert!(
            output.contains("SCHEMA30_BASELINE True"),
            "shell={shell}: {output:?}"
        );
    }

    let module_root_literal = module_root.to_string_lossy().replace('\'', "''");
    let autoload = public_tool_call(
        pep.port(),
        &session,
        699,
        "exec_command",
        json!({
            "command":format!("$env:PSModulePath='{module_root_literal}'; Invoke-LbGen14Auto"),
            "shell":"windows_powershell",
            "yield_time_ms":10000
        }),
    );
    let (autoload, autoload_output) =
        settle_public_command(pep.port(), &session, 10_699, autoload);
    assert_eq!(
        autoload.body["result"]["isError"], false,
        "{:#?}",
        autoload.body
    );
    assert!(
        autoload_output.contains("LB_GEN14_MODULE_AUTOLOAD_SENTINEL"),
        "ordinary PowerShell must retain the current user's native module surface: {autoload_output:?}"
    );

    let quoted = public_tool_call(
        pep.port(),
        &session,
        701,
        "exec_command",
        json!({
            "command":"Write-Output \"a|b\"; Write-Output \"a&b\"; Write-Output 'q|b'; Write-Output 'q&b'; Write-Output '中文输出✓'",
            "shell":"windows_powershell",
            "yield_time_ms":0
        }),
    );
    let (quoted, quoted_output) = settle_public_command(pep.port(), &session, 41_000, quoted);
    assert_eq!(
        quoted.body["result"]["isError"], false,
        "{:#?}",
        quoted.body
    );
    for literal in ["a|b", "a&b", "q|b", "q&b", "中文输出✓"] {
        assert!(
            quoted_output.contains(literal),
            "missing {literal:?}: {quoted_output:?}"
        );
    }

    let powershell_error = public_tool_call(
        pep.port(),
        &session,
        7011,
        "exec_command",
        json!({
            "command":"Write-Error \"READERR 🚀\"",
            "shell":"windows_powershell",
            "yield_time_ms":0
        }),
    );
    let (powershell_error, powershell_error_output) =
        settle_public_command(pep.port(), &session, 42_000, powershell_error);
    assert_eq!(
        powershell_error.body["result"]["isError"], true,
        "{:#?}",
        powershell_error.body
    );
    let powershell_error_data = &powershell_error.body["result"]["structuredContent"]["data"];
    assert!(
        powershell_error_output.contains("READERR 🚀"),
        "{powershell_error_output:?}"
    );
    for private in [
        "PSModuleAutoLoadingPreference",
        "Microsoft.PowerShell.Management",
        "OutputEncoding",
        "_xD83D_",
        "_xDE80_",
    ] {
        assert!(
            !powershell_error_output.contains(private),
            "{powershell_error_output:?}"
        );
    }
    let stderr_ref = powershell_error_data["output_refs"]["stderr"]
        .as_str()
        .unwrap_or_else(|| {
            panic!("PowerShell failure must retain stderr: {powershell_error_data:#?}")
        });
    let retained_error = public_tool_call(
        pep.port(),
        &session,
        7012,
        "command_control",
        json!({"action":"read","output_ref":stderr_ref,"stream":"stderr","offset":0,"limit":1048576}),
    );
    assert_eq!(
        retained_error.body["result"]["isError"], false,
        "{:#?}",
        retained_error.body
    );
    let mismatched_stream = public_tool_call(
        pep.port(),
        &session,
        70121,
        "command_control",
        json!({"action":"read","output_ref":stderr_ref,"stream":"stdout","offset":0,"limit":100}),
    );
    let mismatch_error = &mismatched_stream.body["result"]["structuredContent"]["error"];
    assert_eq!(mismatch_error["code"], "InvalidArgument");
    assert_eq!(mismatch_error["details"]["field"], "stream");
    assert_eq!(mismatch_error["details"]["expected"], "stderr");
    assert_eq!(mismatch_error["details"]["actual"], "stdout");
    let retained_content =
        retained_error.body["result"]["structuredContent"]["data"]["content"]
            .as_str()
            .unwrap_or_default();
    assert!(
        retained_content.contains("READERR 🚀"),
        "{retained_content:?}"
    );
    for private in [
        "PSModuleAutoLoadingPreference",
        "Microsoft.PowerShell.Management",
        "OutputEncoding",
        "_xD83D_",
        "_xDE80_",
    ] {
        assert!(!retained_content.contains(private), "{retained_content:?}");
    }

    let cmd_cd_switch = public_tool_call(
        pep.port(),
        &session,
        7013,
        "exec_command",
        json!({
            "command":"cd /d . && echo LB_CMD_D_OK",
            "shell":"cmd",
            "yield_time_ms":0
        }),
    );
    let (cmd_cd_switch, cmd_cd_output) =
        settle_public_command(pep.port(), &session, 43_000, cmd_cd_switch);
    assert_eq!(
        cmd_cd_switch.body["result"]["isError"], false,
        "{:#?}",
        cmd_cd_switch.body
    );
    assert!(
        cmd_cd_output.contains("LB_CMD_D_OK"),
        "{:#?}",
        cmd_cd_switch.body
    );
    let cmd_escape = public_tool_call(
        pep.port(),
        &session,
        7014,
        "exec_command",
        json!({
            "command":"cd /d C:\\Windows && cd",
            "shell":"cmd",
            "yield_time_ms":10000
        }),
    );
    assert_eq!(
        cmd_escape.body["result"]["isError"], false,
        "{:#?}",
        cmd_escape.body
    );
    assert!(
        cmd_escape.body["result"]["structuredContent"]["data"]["output"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .contains(r"c:\windows"),
        "{:#?}",
        cmd_escape.body
    );

    let auto_utf8 = public_tool_call(
        pep.port(),
        &session,
        702,
        "exec_command",
        json!({
            "command":"Write-Output '自动中文✓'",
            "shell":"auto",
            "yield_time_ms":0
        }),
    );
    let (auto_utf8, auto_utf8_output) =
        settle_public_command(pep.port(), &session, 44_000, auto_utf8);
    assert_eq!(
        auto_utf8.body["result"]["isError"], false,
        "{:#?}",
        auto_utf8.body
    );
    assert!(auto_utf8_output.contains("自动中文✓"));

    for (id, size) in [(760u64, 512u32), (761u64, 64u32)] {
        let viewed = public_tool_call(
            pep.port(),
            &session,
            id,
            "view_image",
            json!({
                "path":"large.png",
                "max_width":size,
                "max_height":size,
                "auto_resize":true,
                "max_bytes":10485760
            }),
        );
        assert_eq!(
            viewed.body["result"]["isError"], false,
            "{:#?}",
            viewed.body
        );
        let data = &viewed.body["result"]["structuredContent"]["data"];
        assert_eq!(data["original_width"], 1024);
        assert_eq!(data["original_height"], 1024);
        assert_eq!(data["width"], size);
        assert_eq!(data["height"], size);
        assert_eq!(data["resized"], true);
        let encoded = viewed.body["result"]["content"][0]["data"]
            .as_str()
            .expect("public image data");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (size, size));
    }

    let one_line = public_tool_call(
        pep.port(),
        &session,
        770,
        "document_workflow",
        json!({"action":"inspect","path":"range.txt","start_block":5,"max_blocks":1}),
    );
    assert_eq!(
        one_line.body["result"]["structuredContent"]["data"]["text"],
        "line5"
    );
    assert_eq!(
        one_line.body["result"]["structuredContent"]["data"]["start_block"],
        5
    );
    assert_eq!(
        one_line.body["result"]["structuredContent"]["data"]["end_block"],
        5
    );
    let three_lines = public_tool_call(
        pep.port(),
        &session,
        771,
        "document_workflow",
        json!({"action":"inspect","path":"range.txt","start_block":1,"max_blocks":3}),
    );
    assert_eq!(
        three_lines.body["result"]["structuredContent"]["data"]["text"],
        "line1\nline2\nline3"
    );
    let invalid_range = public_tool_call(
        pep.port(),
        &session,
        772,
        "document_workflow",
        json!({"action":"inspect","path":"range.txt","start_block":0,"max_blocks":3}),
    );
    assert_eq!(
        invalid_range.body["result"]["structuredContent"]["error"]["code"], "InvalidArgument",
        "{:#?}",
        invalid_range.body
    );
    let past_eof = public_tool_call(
        pep.port(),
        &session,
        773,
        "document_workflow",
        json!({"action":"inspect","path":"range.txt","start_block":999,"max_blocks":2}),
    );
    assert_eq!(
        past_eof.body["result"]["structuredContent"]["error"]["code"], "InvalidArgument",
        "a document block range beyond EOF must fail explicitly: {:#?}",
        past_eof.body
    );

    fixture.shutdown();
}
