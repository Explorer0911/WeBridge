use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

#[test]
fn desired_workspace_change_denies_work_until_runtime_observes_the_same_workspace() {
    let root = repo_root();
    let workspace_a = temp_workspace();
    let workspace_b = temp_workspace();
    let coding = CodingToolsRuntime::start(
        CodingToolsRuntimeConfig::new(
            &root,
            &workspace_a,
            free_port(),
            CodingToolsPermissionMode::Trusted,
        ),
        InternalBearer::new(SYNTHETIC_BEARER).unwrap(),
        Duration::from_secs(10),
    )
    .expect("bundled MCP ready");
    let pep = PolicyEnforcementRuntime::start(coding, policy(&root), PermissionMode::Full)
        .expect("workspace convergence PEP ready");
    let session = initialize(pep.port(), 650)
        .session
        .expect("downstream MCP session");

    pep.test_desired_state
        .as_ref()
        .expect("simulated desired state")
        .set_workspace(Some(DesiredWorkspace::for_runtime_path(&workspace_b)));
    let denied = public_tool_call(
        pep.port(),
        &session,
        651,
        "filesystem",
        json!({"action":"read_file","path":"probe.txt"}),
    );
    assert_tool_error(&denied, "RuntimeUnavailable");
    assert_eq!(pep.control_plane.scheduler().snapshot().work_running, 0);
    assert_eq!(pep.control_plane.scheduler().snapshot().work_queued, 0);

    let _coding = pep.stop().unwrap();
    let _ = fs::remove_dir_all(workspace_a);
    let _ = fs::remove_dir_all(workspace_b);
}

#[test]
fn full_cmd_rmdir_uses_current_user_authority_inside_and_outside_workspace() {
    let root = repo_root();
    let workspace = temp_workspace();
    let probe = workspace.join("test").join("document_workflow_probe");
    fs::create_dir_all(probe.join("nested")).unwrap();
    fs::write(probe.join("nested").join("probe.txt"), b"cleanup").unwrap();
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
        .expect("rmdir PEP ready");
    let session = initialize(pep.port(), 650)
        .session
        .expect("downstream MCP session");
    assert_eq!(
        post(
            pep.port(),
            Some(&session),
            &json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
        )
        .status,
        202
    );

    let response = public_tool_call(
        pep.port(),
        &session,
        651,
        "exec_command",
        json!({
            "shell":"cmd",
            "command":r"rmdir /s /q test\document_workflow_probe",
            "workdir":".",
            "yield_time_ms":10_000,
            "timeout_ms":30_000
        }),
    );
    assert_eq!(response.status, 200, "{:#?}", response.body);
    assert_eq!(
        response.body["result"]["isError"], false,
        "{:#?}",
        response.body
    );
    assert_eq!(
        response.body["result"]["structuredContent"]["data"]["status"], "completed",
        "{:#?}",
        response.body
    );
    assert!(
        !probe.exists(),
        "rmdir must remove the workspace probe tree"
    );

    let outside = workspace.with_extension("outside-rmdir-probe");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), b"keep").unwrap();
    let outside_response = public_tool_call(
        pep.port(),
        &session,
        652,
        "exec_command",
        json!({
            "shell":"cmd",
            "command":format!(r#"rmdir /s /q "{}""#, outside.display()),
            "workdir":".",
            "yield_time_ms":10_000,
            "timeout_ms":30_000
        }),
    );
    assert_eq!(outside_response.status, 200, "{:#?}", outside_response.body);
    assert_eq!(
        outside_response.body["result"]["isError"], false,
        "{:#?}",
        outside_response.body
    );
    assert!(
        !outside.exists(),
        "ordinary shell descendants must retain the same current-user authority"
    );

    let _coding = pep.stop().unwrap();
    let _ = fs::remove_dir_all(workspace);
}

#[test]
fn absolute_and_relative_active_workspace_paths_are_equivalent() {
    let root = repo_root();
    let workspace = temp_workspace();
    let outside = workspace.with_extension("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(workspace.join("absolute.txt"), b"ABSOLUTE_PATH_OK\n").unwrap();
    fs::write(outside.join("outside.txt"), b"OUTSIDE\n").unwrap();
    fs::copy(
        root.join("assets/icons/webridge.png"),
        workspace.join("absolute.png"),
    )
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
    let pep = PolicyEnforcementRuntime::start(coding, policy(&root), PermissionMode::Full)
        .expect("PEP listener ready");
    let session = initialize(pep.port(), 810)
        .session
        .expect("absolute path test session");

    for (id, path) in [
        (811, "absolute.txt".to_string()),
        (
            812,
            workspace
                .join("absolute.txt")
                .to_string_lossy()
                .into_owned(),
        ),
    ] {
        let response = public_tool_call(
            pep.port(),
            &session,
            id,
            "document_workflow",
            json!({"action":"inspect","path":path}),
        );
        assert_eq!(response.status, 200);
        assert_eq!(
            response.body["result"]["isError"], false,
            "in-workspace document path failed: {}",
            response.body
        );
    }

    let workdir = public_tool_call(
        pep.port(),
        &session,
        813,
        "exec_command",
        json!({
            "command":"cd",
            "shell":"cmd",
            "workdir":workspace.to_string_lossy(),
            "yield_time_ms":10000
        }),
    );
    assert_eq!(workdir.status, 200);
    assert_eq!(
        workdir.body["result"]["isError"], false,
        "absolute in-workspace workdir failed: {}",
        workdir.body
    );

    let absolute_redirect_target = workspace.join("absolute-redirect.txt");
    let absolute_redirect = public_tool_call(
        pep.port(),
        &session,
        816,
        "exec_command",
        json!({
            "command":format!(r#"echo ABSOLUTE_REDIRECT_OK>"{}""#, absolute_redirect_target.display()),
            "shell":"cmd",
            "workdir":workspace.to_string_lossy(),
            "yield_time_ms":10000
        }),
    );
    assert_eq!(
        absolute_redirect.body["result"]["isError"], false,
        "absolute in-workspace redirection failed: {}",
        absolute_redirect.body
    );

    let relative_redirect = public_tool_call(
        pep.port(),
        &session,
        817,
        "exec_command",
        json!({
            "command":"echo RELATIVE_REDIRECT_OK>relative-redirect.txt",
            "shell":"cmd",
            "workdir":workspace.to_string_lossy(),
            "yield_time_ms":10000
        }),
    );
    assert_eq!(
        relative_redirect.body["result"]["isError"], false,
        "relative in-workspace redirection failed: {}",
        relative_redirect.body
    );
    assert_eq!(
        fs::read_to_string(&absolute_redirect_target)
            .unwrap()
            .trim(),
        "ABSOLUTE_REDIRECT_OK"
    );
    assert_eq!(
        fs::read_to_string(workspace.join("relative-redirect.txt"))
            .unwrap()
            .trim(),
        "RELATIVE_REDIRECT_OK"
    );

    let outside_redirect_target = outside.join("current-user-redirect.txt");
    let outside_redirect = public_tool_call(
        pep.port(),
        &session,
        818,
        "exec_command",
        json!({
            "command":format!(r#"echo CURRENT_USER_WRITE>"{}""#, outside_redirect_target.display()),
            "shell":"cmd",
            "workdir":workspace.to_string_lossy(),
            "yield_time_ms":10000
        }),
    );
    assert_eq!(
        outside_redirect.body["result"]["isError"], false,
        "ordinary shell must not pretend to enforce structured workspace authority: {}",
        outside_redirect.body
    );
    assert_eq!(
        fs::read_to_string(&outside_redirect_target).unwrap().trim(),
        "CURRENT_USER_WRITE"
    );

    let image = public_tool_call(
        pep.port(),
        &session,
        814,
        "view_image",
        json!({
            "path":workspace.join("absolute.png").to_string_lossy(),
            "max_width":64,
            "max_height":64
        }),
    );
    assert_eq!(image.status, 200);
    assert_eq!(
        image.body["result"]["isError"], false,
        "absolute in-workspace image path failed: {}",
        image.body
    );

    let outside_denied = public_tool_call(
        pep.port(),
        &session,
        815,
        "document_workflow",
        json!({
            "action":"inspect",
            "path":outside.join("outside.txt").to_string_lossy()
        }),
    );
    assert_tool_error(&outside_denied, "WorkspaceDenied");

    let mut coding = pep.stop().expect("absolute path PEP stops");
    coding.stop().expect("absolute path MCP stops");
    cleanup_test_directory(&workspace);
    fs::remove_dir_all(outside).unwrap();
}

#[test]
fn full_scripts_share_current_user_authority_independent_of_path_spelling() {
    let root = repo_root();
    let workspace = temp_workspace();
    let scripts = workspace.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("probe.cmd"), b"@echo LB007_CMD_SCRIPT_OK\r\n").unwrap();
    fs::write(scripts.join("probe.bat"), b"@echo LB007_BAT_SCRIPT_OK\r\n").unwrap();
    fs::write(
        scripts.join("probe.ps1"),
        b"Write-Output 'LB007_PS1_SCRIPT_OK'\r\n",
    )
    .unwrap();

    let outside_name = format!(
        "lb007-outside-{}-{}.cmd",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let outside = workspace.parent().unwrap().join(&outside_name);
    fs::write(
        &outside,
        b"@echo CURRENT_USER_SCRIPT>outside-script.txt\r\n",
    )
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
    .expect("bundled MCP ready for script execution");
    let pep = PolicyEnforcementRuntime::start(coding, policy(&root), PermissionMode::Full)
        .expect("PEP listener ready for script execution");
    let session = initialize(pep.port(), 700)
        .session
        .expect("script E2E MCP session");

    for (id, command, shell, marker) in [
        (701, r"scripts\probe.cmd", "cmd", "LB007_CMD_SCRIPT_OK"),
        (702, r"scripts\probe.bat", "cmd", "LB007_BAT_SCRIPT_OK"),
        (
            703,
            r".\scripts\probe.ps1",
            "windows_powershell",
            "LB007_PS1_SCRIPT_OK",
        ),
    ] {
        let response = public_tool_call(
            pep.port(),
            &session,
            id,
            "exec_command",
            json!({"command":command,"shell":shell,"yield_time_ms":0,"timeout_ms":120000}),
        );
        let (response, output) =
            settle_public_command(pep.port(), &session, 20_000 + id, response);
        assert_eq!(
            response.body["result"]["isError"], false,
            "{:#?}",
            response.body
        );
        assert!(output.contains(marker), "{:#?}", response.body);
    }

    let nul = public_tool_call(
        pep.port(),
        &session,
        705,
        "exec_command",
        json!({
            "command":"echo hidden>nul && echo hidden-error 1>nul 2>nul && echo LB_SCHEMA42_NUL_OK",
            "shell":"cmd",
            "yield_time_ms":0,
            "timeout_ms":120000
        }),
    );
    let (nul, nul_output) = settle_public_command(pep.port(), &session, 20_705, nul);
    assert_eq!(nul.body["result"]["isError"], false, "{:#?}", nul.body);
    assert!(nul_output.contains("LB_SCHEMA42_NUL_OK"));
    for entry in fs::read_dir(&workspace).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        assert_ne!(name, "nul");
        assert_ne!(name, "nul.geminibridge");
    }

    let oem = public_tool_call(
        pep.port(),
        &session,
        706,
        "exec_command",
        json!({
            "command":"echo LB_SCHEMA42_OEM_é中あ한Я",
            "shell":"cmd",
            "yield_time_ms":10000
        }),
    );
    assert_eq!(oem.body["result"]["isError"], false, "{:#?}", oem.body);
    let output = oem.body["result"]["structuredContent"]["data"]["output"]
        .as_str()
        .unwrap_or_default();
    assert!(output.contains("LB_SCHEMA42_OEM_"), "{output:?}");

    let escaped = public_tool_call(
        pep.port(),
        &session,
        704,
        "exec_command",
        json!({
            "command":format!(r"..\{outside_name}"),
            "shell":"cmd",
            "yield_time_ms":10000
        }),
    );
    assert_eq!(
        escaped.body["result"]["isError"], false,
        "{:#?}",
        escaped.body
    );
    assert_eq!(
        fs::read_to_string(workspace.join("outside-script.txt"))
            .unwrap()
            .trim(),
        "CURRENT_USER_SCRIPT"
    );

    let mut coding = pep.stop().expect("script E2E PEP stop");
    coding.stop().expect("script E2E MCP stop");
    drop(coding);
    let _ = fs::remove_file(outside);
    cleanup_test_directory(&workspace);
}
