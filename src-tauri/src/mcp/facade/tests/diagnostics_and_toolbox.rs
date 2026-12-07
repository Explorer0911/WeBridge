use super::*;

#[test]
fn schema42_unified_error_diagnostics_preserve_detail_and_map_transport() {
    let denied =
        FacadeError::new(FacadeErrorCode::PolicyDenied, "denied", false).to_mcp_result();
    let error = &denied["structuredContent"]["error"];
    assert_eq!(error["code"], "PolicyDenied");
    assert_eq!(error["error_code"], "Denied");
    assert_eq!(error["phase"], "policy");
    assert_eq!(error["cause"], "policy_denied");

    let transport =
        normalize_runtime_error(CodingToolsRuntimeError::HttpStatus(400)).to_mcp_result();
    let error = &transport["structuredContent"]["error"];
    assert_eq!(error["code"], "SessionUnavailable");
    assert_eq!(error["error_code"], "Unavailable");
    assert_eq!(error["phase"], "transport");
    assert_eq!(error["cause"], "http_400");
    assert_eq!(error["http_status"], 400);

    let unknown =
        FacadeError::new(FacadeErrorCode::Internal, "internal", false).to_mcp_result();
    assert_eq!(
        unknown["structuredContent"]["error"]["error_code"],
        "Unknown"
    );
    assert_eq!(unknown["structuredContent"]["error"]["phase"], "unknown");
}

#[test]
fn schema42_policy_diagnostics_preserve_canonical_codes() {
    for code in [
        FacadeErrorCode::PolicyDenied,
        FacadeErrorCode::WorkspaceDenied,
        FacadeErrorCode::CapabilityDenied,
        FacadeErrorCode::PrivilegedRouteNotAvailable,
        FacadeErrorCode::ElevationRequired,
    ] {
        let result = FacadeError::new(code, "denied", false).to_mcp_result();
        let error = &result["structuredContent"]["error"];
        assert_eq!(error["code"], code.as_str());
        assert_eq!(error["error_code"], "Denied");
        assert_eq!(error["phase"], "policy");
        assert!(
            error["cause"]
                .as_str()
                .is_some_and(|cause| !cause.is_empty())
        );
    }
}

#[cfg(windows)]
#[test]
fn schema42_toolbox_runs_pinned_tools_through_public_exec_without_ambient_shadowing() {
    use crate::mcp::{CodingToolsPermissionMode, CodingToolsRuntimeConfig, InternalBearer};
    use std::net::{Ipv4Addr, TcpListener};
    use std::time::{Duration, Instant};

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let workspace = std::env::temp_dir().join(format!(
        "webridge-lb012-toolbox-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&workspace).unwrap();
    for name in ["aria2c.cmd", "7z.cmd", "jq.cmd", "curl.cmd"] {
        std::fs::write(workspace.join(name), b"@echo LB_TOOLBOX_FAKE_SHADOW\r\n").unwrap();
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let runtime = CodingToolsRuntime::start(
        CodingToolsRuntimeConfig::new(
            &root,
            &workspace,
            port,
            CodingToolsPermissionMode::Trusted,
        ),
        InternalBearer::new("LB012_TOOLBOX_SYNTHETIC_BEARER").unwrap(),
        Duration::from_secs(10),
    )
    .expect("bundled coding runtime for Toolbox acceptance");
    let executions = ExecutionRegistry::for_workspace(runtime.workspace()).unwrap();
    let mut facade =
        AgentFacade::from_coding_runtime_with_executions(runtime, policy(), executions)
            .unwrap();
    assert_eq!(facade.public_tools()["tools"].as_array().unwrap().len(), 9);
    let context = facade
        .call_tool(
            PermissionMode::Full,
            "workspace_context",
            json!({"detail":"compact"}),
            None,
            |_| {},
        )
        .unwrap();
    let toolbox = &context["structuredContent"]["data"]["runtime_availability"]["toolbox"];
    for name in ["aria2c", "7z", "jq", "curl"] {
        assert_eq!(
            toolbox[name]["status"], "ready",
            "{name} probe was not ready: {toolbox:#}"
        );
    }

    for (command, shell, expected) in [
        ("aria2c --version", "cmd", "aria2 version 1.37.0"),
        ("7z", "cmd", "7-Zip (a) 26.02"),
        ("jq --version", "cmd", "jq-1.8.2"),
        ("curl --version", "cmd", "curl "),
        ("curl.exe --version", "windows_powershell", "curl "),
    ] {
        let mut result = facade
            .call_tool(
                PermissionMode::Full,
                "exec_command",
                json!({"command":command,"shell":shell,"yield_time_ms":0,"timeout_ms":120000,"max_output_bytes":65536}),
                None,
                |_| {},
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(150);
        let mut output = String::new();
        loop {
            output.push_str(
                result["structuredContent"]["data"]["output"]
                    .as_str()
                    .unwrap_or_default(),
            );
            if result["structuredContent"]["data"]["status"] != "running" {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{command} ({shell}) did not converge: {result:#}"
            );
            let public_session = result["structuredContent"]["data"]["session_id"]
                .as_str()
                .expect("running command has PublicSessionId")
                .to_string();
            result = facade
                .call_tool(
                    PermissionMode::Full,
                    "command_control",
                    json!({"action":"poll","session_id":public_session,"wait_ms":1000}),
                    None,
                    |_| {},
                )
                .unwrap();
        }
        assert_eq!(result["isError"], false, "{command} ({shell}): {result:#}");
        assert!(
            output.contains(expected),
            "{command} ({shell}) did not use expected Toolbox executable: {output}"
        );
        assert!(
            !output.contains("LB_TOOLBOX_FAKE_SHADOW"),
            "{command} resolved through workspace shadow: {output}"
        );
    }

    let mut runtime = facade.into_runtime();
    runtime.stop().unwrap();
    drop(runtime);
    std::fs::remove_dir_all(workspace).unwrap();
}
