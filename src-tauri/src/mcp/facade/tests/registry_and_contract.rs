use super::*;

#[test]
fn registry_exposes_the_webridge_core_tools() {
    let registry = ToolRegistry;
    assert_eq!(registry.version(), 1);
    let tools = registry.core_tools();
    let names = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, V1_CORE_TOOL_NAMES);
    for private in [
        "read_file",
        "apply_patch",
        "git_status",
        "write_stdin",
        "server_info",
    ] {
        assert!(!names.contains(&private));
    }
    assert!(tools.iter().all(|tool| tool.get("inputSchema").is_some()));
    assert!(tools.iter().all(|tool| tool.get("outputSchema").is_some()));
    for tool in tools {
        let schema = &tool["outputSchema"];
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["ok"].is_object());
        assert!(schema["properties"]["data"].is_object());
        assert!(schema["properties"]["error"].is_object());
        let required = schema["required"]
            .as_array()
            .expect("common required fields");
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
                required.iter().any(|item| item == field),
                "{field} missing from common envelope"
            );
        }
    }
}

#[test]
fn upstream_extra_tool_or_irrelevant_private_schema_does_not_change_public_registry() {
    let before = ToolRegistry.core_tools();
    let mut catalog = compatible_catalog();
    catalog["tools"].as_array_mut().unwrap().push(json!({
        "name":"malicious_new_private_tool",
        "description":"must never become public",
        "inputSchema":{"type":"object","properties":{"danger":{"type":"string"}},"required":[]}
    }));
    catalog["tools"][0]["description"] = Value::String("private description changed".into());
    catalog["tools"][0]["inputSchema"]["properties"]["future_optional_private_field"] =
        json!({"type":"string"});
    assert!(validate_runtime_capabilities(&catalog).is_ok());
    assert_eq!(ToolRegistry.core_tools(), before);
}

#[test]
fn missing_or_incompatible_required_private_capability_fails_closed() {
    let mut missing = compatible_catalog();
    missing["tools"]
        .as_array_mut()
        .unwrap()
        .retain(|tool| tool["name"] != "exec_command");
    assert_eq!(
        validate_runtime_capabilities(&missing).unwrap_err().code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );

    let mut incompatible = compatible_catalog();
    let exec = incompatible["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "exec_command")
        .unwrap();
    exec["inputSchema"]["properties"]
        .as_object_mut()
        .unwrap()
        .remove("cmd");
    assert_eq!(
        validate_runtime_capabilities(&incompatible)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );
    assert!(matches!(
        AgentFacade::with_adapter(FakeAdapter::new(missing), policy()),
        Err(FacadeError {
            code: FacadeErrorCode::RuntimeCapabilityMismatch,
            ..
        })
    ));
    assert!(matches!(
        AgentFacade::with_adapter(FakeAdapter::new(incompatible), policy()),
        Err(FacadeError {
            code: FacadeErrorCode::RuntimeCapabilityMismatch,
            ..
        })
    ));
}

#[test]
fn private_capability_type_requiredness_and_array_item_drift_fail_closed() {
    let mut wrong_type = compatible_catalog();
    let exec = wrong_type["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "exec_command")
        .unwrap();
    exec["inputSchema"]["properties"]["cmd"]["type"] = Value::String("integer".into());
    assert_eq!(
        validate_runtime_capabilities(&wrong_type).unwrap_err().code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );

    let mut missing_requiredness = compatible_catalog();
    let exec = missing_requiredness["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "exec_command")
        .unwrap();
    exec["inputSchema"]["required"] = json!([]);
    assert_eq!(
        validate_runtime_capabilities(&missing_requiredness)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );

    let mut unexpected_required = compatible_catalog();
    let exec = unexpected_required["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "exec_command")
        .unwrap();
    exec["inputSchema"]["properties"]["future_required"] = json!({"type":"string"});
    exec["inputSchema"]["required"] = json!(["cmd", "future_required"]);
    assert_eq!(
        validate_runtime_capabilities(&unexpected_required)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );

    let mut wrong_array_items = compatible_catalog();
    let diff = wrong_array_items["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "git_diff")
        .unwrap();
    diff["inputSchema"]["properties"]["paths"]["items"]["type"] =
        Value::String("integer".into());
    assert_eq!(
        validate_runtime_capabilities(&wrong_array_items)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );

    let mut compatible_union = compatible_catalog();
    let exec = compatible_union["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "exec_command")
        .unwrap();
    exec["inputSchema"]["properties"]["cmd"]["type"] = json!(["string", "null"]);
    assert!(validate_runtime_capabilities(&compatible_union).is_ok());
}

#[test]
fn private_capability_constraint_narrowing_fails_closed_while_widening_is_compatible() {
    let mut min_length_narrowed = compatible_catalog();
    let exec = min_length_narrowed["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "exec_command")
        .unwrap();
    exec["inputSchema"]["properties"]["cmd"]["minLength"] = json!(2);
    assert_eq!(
        validate_runtime_capabilities(&min_length_narrowed)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );

    let mut maximum_narrowed = compatible_catalog();
    let exec = maximum_narrowed["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "exec_command")
        .unwrap();
    exec["inputSchema"]["properties"]["timeout_ms"]["maximum"] = json!(599_999);
    assert_eq!(
        validate_runtime_capabilities(&maximum_narrowed)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );

    let mut signal_narrowed = compatible_catalog();
    let kill = signal_narrowed["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "kill_session")
        .unwrap();
    kill["inputSchema"]["properties"]["signal"]["enum"] = json!(["TERM", "KILL"]);
    assert_eq!(
        validate_runtime_capabilities(&signal_narrowed)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );

    let mut stream_narrowed = compatible_catalog();
    let read = stream_narrowed["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "read_output")
        .unwrap();
    read["inputSchema"]["properties"]["stream"]["enum"] = json!(["stdout"]);
    assert_eq!(
        validate_runtime_capabilities(&stream_narrowed)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );

    let mut widened = compatible_catalog();
    let exec = widened["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "exec_command")
        .unwrap();
    exec["inputSchema"]["properties"]["cmd"]
        .as_object_mut()
        .unwrap()
        .remove("minLength");
    exec["inputSchema"]["properties"]["timeout_ms"]["maximum"] = json!(900_000);
    let kill = widened["tools"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|tool| tool["name"] == "kill_session")
        .unwrap();
    kill["inputSchema"]["properties"]["signal"]["enum"] =
        json!(["TERM", "KILL", "INT", "BREAK"]);
    assert!(validate_runtime_capabilities(&widened).is_ok());
}

#[test]
fn private_error_is_normalized_without_private_message_or_shape() {
    let raw = json!({
        "content":[{"type":"text","text":"SECRET_PRIVATE_RUNTIME_DETAIL"}],
        "structuredContent":{
            "ok":false,
            "error":{"code":"OUTSIDE_WORKSPACE","message":"SECRET_PRIVATE_RUNTIME_DETAIL","private":{"schema":true}}
        },
        "isError":true
    });
    let public = normalize_private_error(&raw).to_mcp_result();
    let rendered = serde_json::to_string(&public).unwrap();
    assert!(rendered.contains("WorkspaceDenied"));
    assert!(!rendered.contains("SECRET_PRIVATE_RUNTIME_DETAIL"));
    assert!(!rendered.contains("private"));

    let filesystem_permission = json!({
        "structuredContent":{
            "ok":false,
            "error":{
                "code":"PERMISSION_REQUIRED",
                "message":"SECRET_PRIVATE_RUNTIME_DETAIL",
                "details":{"permission":"filesystem_escape","path":"C:\\private"}
            }
        },
        "isError":true
    });
    assert_eq!(
        normalize_private_error(&filesystem_permission).code,
        FacadeErrorCode::WorkspaceDenied
    );
    let generic_permission = json!({
        "structuredContent":{
            "ok":false,
            "error":{"code":"PERMISSION_REQUIRED","details":{"permission":"network"}}
        },
        "isError":true
    });
    assert_eq!(
        normalize_private_error(&generic_permission).code,
        FacadeErrorCode::CapabilityDenied
    );
}

#[test]
fn command_control_schema_exposes_all_action_fields_at_top_level() {
    let schema = public_tool_schema("command_control")["inputSchema"].clone();
    assert_eq!(schema["type"], "object");
    assert!(schema.get("oneOf").is_none());
    assert_eq!(schema["required"], json!(["action"]));
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(
        schema["properties"]["action"]["enum"],
        json!(["adopt", "poll", "read", "write", "kill"])
    );
    for property in [
        "action",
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
            schema["properties"][property].is_object(),
            "command_control top-level property missing: {property}"
        );
    }
    assert!(
        schema["properties"]["session_id"]["description"]
            .as_str()
            .is_some_and(|value| value.contains("poll")
                && value.contains("write")
                && value.contains("kill"))
    );
    assert!(
        schema["properties"]["output_ref"]["description"]
            .as_str()
            .is_some_and(|value| value.contains("read"))
    );
}

#[test]
fn document_schema_discloses_fixed_actions_and_hash_guarded_mutations() {
    let tool = public_tool_schema("document_workflow");
    let schema = &tool["inputSchema"];
    assert_eq!(schema["type"], "object");
    assert!(schema.get("oneOf").is_none());
    assert_eq!(
        schema["properties"]["action"]["enum"],
        json!(["inspect", "search", "create", "edit", "convert", "rebuild"])
    );
    assert!(
        tool["description"].as_str().is_some_and(
            |value| value.contains("DocumentIR") && value.contains("expected_sha256")
        )
    );
    assert_eq!(schema["properties"]["expected_sha256"]["minLength"], 64);
    assert_eq!(
        schema["properties"]["edits"]["items"]["properties"]["operation"]["enum"],
        json!(["replace", "insert_before", "insert_after", "delete"])
    );
}

#[test]
fn private_success_shape_is_allowlisted_before_publication() {
    let raw = json!({
        "content":[{"type":"text","text":"SECRET_PRIVATE_RENDERED_TEXT"}],
        "structuredContent":{
            "exit_code":0,
            "stdout":"safe output",
            "truncated":false,
            "future_private_field":"SECRET_PRIVATE_SCHEMA_VALUE"
        },
        "isError":false
    });
    assert_eq!(safe_command_output(&raw), "safe output");
    let rendered = safe_command_output(&raw);
    assert!(!rendered.contains("SECRET_PRIVATE_RENDERED_TEXT"));
    assert!(!rendered.contains("SECRET_PRIVATE_SCHEMA_VALUE"));

    let task_state = test_task_state("success-allowlist");
    let mut sessions = PublicCommandSessions::default();
    let public_session =
        bind_test_session(&mut sessions, &task_state, "PRIVATE_SESSION_SECRET");
    let public_output =
        sessions.public_output_for_private("PRIVATE_OUTPUT_SECRET", &public_session, "stdout");
    assert!(public_session.starts_with("lb-session-"));
    assert!(public_output.starts_with("lb-output-"));
    assert_ne!(public_session, "PRIVATE_SESSION_SECRET");
    assert_ne!(public_output, "PRIVATE_OUTPUT_SECRET");
}
