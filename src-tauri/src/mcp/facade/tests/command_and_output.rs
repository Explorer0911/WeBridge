use super::*;

#[test]
fn local_retained_output_handles_are_fifo_bounded_without_evicting_private_handles() {
    let mut sessions = PublicCommandSessions::default();
    let private =
        sessions.public_output_for_private("PRIVATE_OUTPUT_SECRET", "session-a", "stdout");
    let first =
        sessions.retain_local_output(McpSessionId::new("owner"), "stdout", "first".into());
    let mut latest = String::new();
    for index in 1..=MAX_LOCAL_RETAINED_OUTPUT_HANDLES {
        latest = sessions.retain_local_output(
            McpSessionId::new("owner"),
            "stderr",
            format!("retained-{index}"),
        );
    }

    assert!(sessions.local_output(&first).is_none());
    assert_eq!(
        sessions.private_output(&private).as_deref(),
        Some("PRIVATE_OUTPUT_SECRET")
    );
    assert_eq!(
        sessions.local_output(&latest),
        Some((
            "stderr".into(),
            format!("retained-{MAX_LOCAL_RETAINED_OUTPUT_HANDLES}")
        ))
    );
}

#[test]
fn command_adapter_mappings_reap_when_the_execution_owner_reaps() {
    let executions = test_task_state("mapping-reap");
    let mut sessions = PublicCommandSessions::default();
    let public = "expired-public-session".to_string();
    sessions.sessions.insert(
        public.clone(),
        PublicCommandSession {
            execution_id: ExecutionId::new("expired-execution"),
            started_at: Instant::now(),
            pending_output: String::new(),
            pending_output_truncated: false,
            stderr_protocol_buffer: String::new(),
        },
    );
    let output =
        sessions.public_output_for_private("expired-private-output", &public, "stdout");

    sessions.reap_expired_mappings(&executions);

    assert!(!sessions.sessions.contains_key(&public));
    assert!(sessions.private_output(&output).is_none());
}

#[test]
fn powershell_startup_progress_clixml_is_not_public_command_output_but_errors_are_preserved() {
    let progress =
        "#< CLIXML\r\n<Objs><Obj S=\"progress\"><S>Preparing modules</S></Obj></Objs>";
    assert_eq!(public_command_stderr(progress), "");
    let error =
        "#< CLIXML\r\n<Objs><Obj S=\"progress\"/><Obj S=\"Error\"><S>boom</S></Obj></Objs>";
    assert_eq!(public_command_stderr(error), "boom");
    assert_eq!(public_command_stderr("plain error\r\n"), "plain error\r\n");

    let wrapped_error = "#< CLIXML\r\n<Objs><S S=\"Error\">Set-Variable -Name PSModuleAutoLoadingPreference -Value None -Option Constant -Force;Import-Module -Name 'C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\Modules\\Microsoft.PowerShell.Management\\Microsoft.PowerShell.Management.psd1' -ErrorAction Stop;[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false);$OutputEncoding=[Console]::OutputEncodi_x000D__x000A_</S><S S=\"Error\">ng;Write-Error 'READERR _xD83D__xDE80_' : READERR _xD83D__xDE80__x000D__x000A_</S><S S=\"Error\">    + CategoryInfo : NotSpecified_x000D__x000A_</S></Objs>";
    let public = public_command_stderr(wrapped_error);
    assert!(public.contains("READERR 🚀"), "{public:?}");
    assert!(public.contains("Write-Error"), "{public:?}");
    for private in [
        "PSModuleAutoLoadingPreference",
        "Microsoft.PowerShell.Management",
        "OutputEncoding",
        "_xD83D_",
        "_xDE80_",
    ] {
        assert!(!public.contains(private), "{public:?}");
    }
}

#[test]
fn fragmented_powershell_progress_clixml_is_buffered_until_safely_classified() {
    let task_state = test_task_state("clixml");
    let mut sessions = PublicCommandSessions::default();
    let public = bind_test_session(&mut sessions, &task_state, "PRIVATE_CLIXML");
    assert_eq!(sessions.filter_private_stderr(&public, "#< CLIXML\r\n"), "");
    assert_eq!(
        sessions.filter_private_stderr(
            &public,
            "<Objs><Obj S=\"progress\"><S>Preparing modules</S></Obj>"
        ),
        ""
    );
    assert_eq!(sessions.filter_private_stderr(&public, "</Objs>"), "");
    assert_eq!(
        sessions.filter_private_stderr(&public, "real stderr\r\n"),
        "real stderr\r\n"
    );

    let public_error = bind_test_session(&mut sessions, &task_state, "PRIVATE_CLIXML_ERROR");
    assert_eq!(
        sessions.filter_private_stderr(&public_error, "#< CLIXML\r\n"),
        ""
    );
    let visible = sessions.filter_private_stderr(
        &public_error,
        "<Objs><Obj S=\"Error\"><S>boom</S></Obj></Objs>tail\r\n",
    );
    assert_eq!(visible, "boomtail\r\n");
    assert!(!visible.contains("CLIXML"));
    assert!(!visible.contains("</Obj"));
}

#[test]
fn consecutive_headerless_powershell_progress_envelopes_never_leak() {
    let task_state = test_task_state("clixml-consecutive");
    let mut sessions = PublicCommandSessions::default();
    let public = bind_test_session(&mut sessions, &task_state, "PRIVATE_CLIXML_CONSECUTIVE");
    let visible = sessions.filter_private_stderr(
        &public,
        "#< CLIXML\r\n<Objs><Obj S=\"progress\"><S>Preparing</S></Obj></Objs>\r\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><Obj S=\"progress\"><MS><S>Preparing modules for first use.</S></MS></Obj></Objs>real stderr\r\n",
    );
    assert!(visible.contains("real stderr"));
    assert!(!visible.contains("CLIXML"));
    assert!(!visible.contains("<Objs"));
    assert!(!visible.contains("<Obj"));
    assert!(!visible.contains("<MS"));
    assert!(!visible.contains("</Obj"));
}

#[test]
fn retained_stderr_clixml_and_mid_envelope_pages_never_expose_private_framing() {
    let progress =
        "#< CLIXML\r\n<Objs><Obj S=\"progress\"><S>Preparing modules</S></Obj></Objs>";
    assert_eq!(public_command_stderr(progress), "");

    let error = "#< CLIXML\r\n<Objs><Obj S=\"Error\"><S>boom &amp; detail_x000D__x000A_next</S></Obj></Objs>";
    assert_eq!(public_command_stderr(error), "boom & detail\r\nnext");

    for page in [
        "MS></Obj></Objs>",
        "<MS><S>private-progress</S></MS></Obj></Objs>",
        "m &amp; detail</S></Obj></Objs>",
        "<Obj S=\"progress\"><S>Preparing modules</S></Obj></Objs>",
    ] {
        let public = public_command_stderr(page);
        assert!(!public.contains("CLIXML"), "{public:?}");
        assert!(!public.contains("<Obj"), "{public:?}");
        assert!(!public.contains("</Obj"), "{public:?}");
        assert!(!public.contains("<MS"), "{public:?}");
        assert!(!public.contains("</MS"), "{public:?}");
    }

    for retained_content in [progress, "MS></Obj></Objs>"] {
        let raw = json!({
            "structuredContent":{
                "stream":"stderr",
                "offset":64,
                "requested_offset":64,
                "limit":128,
                "content":retained_content,
                "next_offset":192,
                "truncated":false
            }
        });
        let normalized = CodingToolsRuntimeAdapter::normalize_read_output(
            &raw,
            "lb-output-retained-regression",
        );
        let content = normalized["structuredContent"]["data"]["content"]
            .as_str()
            .unwrap_or_default();
        assert_eq!(content, "");
        let rendered = serde_json::to_string(&normalized).unwrap();
        assert!(!rendered.contains("CLIXML"));
        assert!(!rendered.contains("</Obj"));
    }
}

#[test]
fn schema36_retained_output_maps_total_stream_bytes_without_faking_page_end() {
    let raw = json!({
        "structuredContent":{
            "stream":"stdout",
            "offset":512,
            "requested_offset":512,
            "limit":512,
            "content":"hello",
            "next_offset":1024,
            "total_stream_bytes":8192,
            "truncated":true
        }
    });
    let normalized =
        CodingToolsRuntimeAdapter::normalize_read_output(&raw, "lb-output-schema36");
    let data = &normalized["structuredContent"]["data"];
    assert_eq!(data["returned_bytes"], 5);
    assert_eq!(data["total_bytes"], 8192);
    assert_eq!(data["offset"], 512);
    assert_eq!(data["next_offset"], 1024);
}

#[test]
fn git_success_shape_is_rebuilt_from_typed_allowlists() {
    let cases = [
        (
            GitWorkflowAction::Status,
            json!({
                "structuredContent":{
                    "ok":true,"is_repo":true,"branch":"main","ahead":0,"behind":0,
                    "clean":false,"truncated":false,"future_private":"SECRET_TOP",
                    "entries":[{"path":"a.txt","original_path":null,"index_status":"M","worktree_status":" ","private":"SECRET_NESTED"}]
                }
            }),
        ),
        (
            GitWorkflowAction::Diff,
            json!({
                "structuredContent":{
                    "ok":true,"diff":"diff --git a/a b/a","truncated":false,"warnings":["safe"],
                    "future_private":"SECRET_TOP","files":[{"path":"a","status":"modified","binary":false,"private":"SECRET_NESTED"}]
                }
            }),
        ),
        (
            GitWorkflowAction::Log,
            json!({
                "structuredContent":{
                    "ok":true,"is_repo":true,"ref":"HEAD","path":".","max_count":20,"skip":0,"truncated":false,
                    "warnings":[],"next_action":{"tool":"git_log","private":"SECRET_NAV"},"future_private":"SECRET_TOP",
                    "commits":[{"hash":"abc","short_hash":"abc","author_name":"A","author_email":"a@example.invalid","author_date":"2026-01-01","subject":"s","private":"SECRET_NESTED"}]
                }
            }),
        ),
        (
            GitWorkflowAction::Show,
            json!({
                "structuredContent":{
                    "ok":true,"is_repo":true,"rev":"HEAD","content":"safe","truncated":false,"warnings":[],
                    "future_private":"SECRET_TOP","files":[{"path":"a","status":"modified","binary":false,"private":"SECRET_NESTED"}]
                }
            }),
        ),
        (
            GitWorkflowAction::Blame,
            json!({
                "structuredContent":{
                    "ok":true,"is_repo":true,"path":"a","rev":null,"start_line":1,"end_line":1,"max_lines":200,
                    "truncated":false,"warnings":[],"next_action":{"tool":"git_blame","private":"SECRET_NAV"},"future_private":"SECRET_TOP",
                    "lines":[{"commit":"abc","original_line":1,"line":1,"author":"A","author_mail":"<a@example.invalid>","author_time":"1","summary":"s","content":"safe","private":"SECRET_NESTED"}]
                }
            }),
        ),
    ];
    for (action, raw) in cases {
        let public = normalize_git_success(action, &raw);
        let rendered = serde_json::to_string(&public).unwrap();
        assert!(!rendered.contains("future_private"));
        assert!(!rendered.contains("SECRET_TOP"));
        assert!(!rendered.contains("SECRET_NESTED"));
        assert!(!rendered.contains("SECRET_NAV"));
        assert!(!rendered.contains("next_action"));
    }
}

#[test]
fn git_error_is_not_projected_as_empty_success() {
    let raw = json!({
        "isError":true,
        "structuredContent":{
            "ok":false,
            "error":{
                "code":"GIT_ERROR",
                "message":"fatal: ambiguous argument 'definitely-not-a-ref'"
            }
        }
    });
    let error = normalize_git_error(&raw);
    assert_eq!(error.code, FacadeErrorCode::ProcessFailed);
    let public = error.to_mcp_result();
    assert_eq!(public["isError"], true);
    assert_eq!(
        public["structuredContent"]["error"]["details"]["git_error_code"],
        "GIT_ERROR"
    );
    assert!(
        public["structuredContent"]["error"]["details"]["git_message"]
            .as_str()
            .is_some_and(|message| message.contains("definitely-not-a-ref"))
    );
}

#[test]
fn image_success_content_is_rebuilt_without_private_item_fields() {
    let raw = json!({
        "content":[
            {"type":"image","data":"BASE64","mimeType":"image/png","private":"SECRET_IMAGE"},
            {"type":"text","text":"safe text","private":"SECRET_TEXT"},
            {"type":"resource","uri":"SECRET_RESOURCE"}
        ],
        "structuredContent":{"ok":true,"future_private":"SECRET_STRUCTURED"},
        "isError":false
    });
    let public = normalize_image_success(&raw);
    assert_eq!(public["content"].as_array().unwrap().len(), 2);
    assert_eq!(
        public["content"][0],
        json!({"type":"image","data":"BASE64","mimeType":"image/png"})
    );
    assert_eq!(
        public["content"][1],
        json!({"type":"text","text":"safe text"})
    );
    let rendered = serde_json::to_string(&public).unwrap();
    for private in [
        "SECRET_IMAGE",
        "SECRET_TEXT",
        "SECRET_RESOURCE",
        "SECRET_STRUCTURED",
        "future_private",
    ] {
        assert!(!rendered.contains(private));
    }
}

#[test]
fn internal_workspace_context_defers_authority_to_the_control_plane_mapper() {
    let mut facade =
        AgentFacade::with_adapter(FakeAdapter::new(compatible_catalog()), policy()).unwrap();
    let result = facade
        .call_tool(
            PermissionMode::Full,
            "workspace_context",
            json!({}),
            None,
            |_| {},
        )
        .unwrap();
    let data = stable_data(&result);
    assert!(data.get("permission_mode").is_none());
    assert!(data.get("authority").is_none());
    assert!(
        data["capabilities"]["public_tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "exec_command")
    );
    assert!(data["shell_discovery"].is_object());
}

#[test]
fn schema39_exec_dry_run_completes_without_creating_public_session() {
    let mut facade =
        AgentFacade::with_adapter(FakeAdapter::new(compatible_catalog()), policy()).unwrap();
    let result = facade
        .call_tool(
            PermissionMode::Full,
            "exec_command",
            json!({"command":"where cmd","shell":"cmd","workdir":".","dry_run":true}),
            None,
            |_| {},
        )
        .unwrap();
    let data = stable_data(&result);
    assert_eq!(data["status"], "completed");
    assert_eq!(data["would_execute"], false);
    assert_eq!(data["route"], "ordinary");
    assert!(data.get("session_id").is_none());

    let schema = public_tool_schema("exec_command");
    let schema_fields = schema["inputSchema"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    assert_eq!(
        schema_fields,
        EXEC_COMMAND_FIELDS.into_iter().collect::<BTreeSet<_>>()
    );

    for invalid in [
        json!({"command":"where cmd","unknown_field":true}),
        json!({"command":"where cmd","dry_run":"true"}),
        json!({"command":"where cmd","timeout_ms":0}),
    ] {
        let rejected = facade
            .call_tool(PermissionMode::Full, "exec_command", invalid, None, |_| {})
            .unwrap();
        assert_eq!(
            rejected["structuredContent"]["error"]["code"],
            "InvalidArgument"
        );
    }
}

#[test]
fn schema36_agent_dry_run_can_explain_process_restriction_in_edit() {
    let mut facade =
        AgentFacade::with_adapter(FakeAdapter::new(compatible_catalog()), policy()).unwrap();
    let result = facade
        .call_tool(
            PermissionMode::Edit,
            "agent_workflow",
            json!({
                "action":"diagnose",
                "path":".",
                "commands":[{"command":"echo hello","shell":"cmd","workdir":"."}],
                "dry_run":true
            }),
            None,
            |_| {},
        )
        .unwrap();
    let data = stable_data(&result);
    assert_eq!(data["state"], "completed");
    assert_eq!(data["commands"][0]["would_execute"], false);
    assert_eq!(data["commands"][0]["route"], "workspace_restricted");
}

#[test]
fn raw_upstream_name_is_not_a_public_registry_entry() {
    let registry = ToolRegistry;
    assert!(registry.contains("exec_command"));
    assert!(!registry.contains("read_file"));
    assert!(!registry.contains("request_permissions"));
}

#[test]
fn every_advertised_agent_and_document_action_has_an_executable_facade_contract() {
    let mut facade =
        AgentFacade::with_adapter(FakeAdapter::new(compatible_catalog()), policy()).unwrap();
    for action in [
        "diagnose",
        "bugfix",
        "feature",
        "refactor",
        "test_failure",
        "build_release",
        "document",
        "custom",
    ] {
        let result = facade
            .dispatch(
                PermissionMode::Full,
                "agent_workflow",
                json!({"action":action}),
                None,
            )
            .unwrap();
        assert_eq!(result["isError"], false, "action={action}: {result:#?}");
        assert_eq!(
            result["structuredContent"]["data"]["state"], "context_ready",
            "action={action}"
        );
    }
    let resume = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"resume"}),
            None,
        )
        .expect_err("resume without a durable checkpoint must not masquerade as context_ready");
    assert_eq!(resume.code, FacadeErrorCode::NotFound);
    let diagnose_command = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({
                "action":"diagnose",
                "commands":[{"command":"echo diagnose","shell":"cmd"}]
            }),
            None,
        )
        .unwrap();
    assert_eq!(diagnose_command["isError"], false, "{diagnose_command:#?}");
    assert_eq!(
        diagnose_command["structuredContent"]["data"]["state"],
        "completed"
    );
    for (action, arguments) in [
        ("inspect", json!({"action":"inspect","path":"doc.txt"})),
        (
            "search",
            json!({"action":"search","path":"doc.txt","query":"old"}),
        ),
        (
            "create",
            json!({"action":"create","path":"new.txt","content":"new"}),
        ),
        (
            "edit",
            json!({"action":"edit","path":"doc.txt","expected_sha256":"a".repeat(64),"edits":[{"operation":"replace","block_id":"block-1","content":"new"}]}),
        ),
        (
            "convert",
            json!({"action":"convert","source":"doc.txt","path":"copy.txt"}),
        ),
        (
            "rebuild",
            json!({"action":"rebuild","path":"doc.txt","content":"rebuilt","expected_sha256":"a".repeat(64)}),
        ),
    ] {
        let result = facade
            .dispatch(PermissionMode::Full, "document_workflow", arguments, None)
            .unwrap();
        assert_eq!(result["isError"], false, "action={action}: {result:#?}");
    }
}

#[test]
fn session_handles_are_opaque_terminal_monotonic_and_runtime_loss_is_stable() {
    let task_state = test_task_state("terminal-monotonic");
    let mut sessions = PublicCommandSessions::default();
    let public = bind_test_session(&mut sessions, &task_state, "PRIVATE_SESSION");
    assert!(public.starts_with("lb-session-"));
    assert_ne!(public, "PRIVATE_SESSION");
    let completed = stable_success(json!({"status":"completed"}), "done");
    sessions
        .mark_terminal(&public, completed.clone(), &task_state)
        .unwrap();
    sessions
        .mark_terminal(
            &public,
            stable_command_error(FacadeErrorCode::ProcessFailed, "failed", Map::new()),
            &task_state,
        )
        .unwrap();
    let terminal = task_state
        .execution_for_public_session(&PublicSessionId::new(public.clone()))
        .expect("completed execution remains authoritative");
    assert!(matches!(
        terminal.state,
        ExecutionState::Terminal(ExecutionTerminal {
            outcome: TerminalOutcome::Completed,
            ..
        })
    ));

    let lost = bind_test_session(&mut sessions, &task_state, "PRIVATE_LOST");
    sessions.mark_all_running_lost(&task_state).unwrap();
    assert!(task_state.running().is_empty());
    let terminal = task_state
        .execution_for_public_session(&PublicSessionId::new(lost))
        .expect("lost execution remains authoritative");
    assert!(matches!(
        terminal.state,
        ExecutionState::Terminal(ExecutionTerminal {
            outcome: TerminalOutcome::Lost,
            ..
        })
    ));

    let cancelled = bind_test_session(&mut sessions, &task_state, "PRIVATE_CANCELLED");
    task_state
        .request_cancellation(&PublicSessionId::new(cancelled.clone()), "KILL")
        .expect("record cancellation before touching the runtime");
    sessions
        .mark_error_terminal(&cancelled, &session_unavailable(), &task_state)
        .expect("runtime disappearance settles through the execution owner");
    let terminal = task_state
        .execution_for_public_session(&PublicSessionId::new(cancelled))
        .expect("cancelled execution remains authoritative");
    assert!(matches!(
        terminal.state,
        ExecutionState::Terminal(ExecutionTerminal {
            outcome: TerminalOutcome::Cancelled,
            error_code: Some(ref code),
            ..
        }) if code == "ProcessCancelled"
    ));
}

#[test]
fn public_session_pending_output_is_incremental_and_terminal_does_not_replay() {
    let task_state = test_task_state("incremental");
    let mut sessions = PublicCommandSessions::default();
    let public = bind_test_session(&mut sessions, &task_state, "PRIVATE_INCREMENTAL");
    sessions.append_pending(&public, "poll-1\n");
    let first = sessions.running_with_pending(&public).unwrap();
    assert_eq!(first["structuredContent"]["data"]["output"], "poll-1\n");
    assert!(sessions.running_with_pending(&public).is_none());

    sessions.append_pending(&public, "poll-2\n");
    let second = sessions.running_with_pending(&public).unwrap();
    assert_eq!(second["structuredContent"]["data"]["output"], "poll-2\n");
    assert!(sessions.running_with_pending(&public).is_none());

    sessions.append_pending(&public, "tail\n");
    let terminal_response = stable_command_error(
        FacadeErrorCode::ProcessCancelled,
        "命令已取消",
        Map::from_iter([
            ("status".into(), Value::String("cancelled".into())),
            ("output".into(), Value::String("private-final".into())),
        ]),
    );
    sessions
        .mark_terminal(&public, terminal_response.clone(), &task_state)
        .unwrap();
    let terminal = sessions.terminal_with_pending(&public, terminal_response.clone());
    assert_eq!(terminal["structuredContent"]["data"]["output"], "tail\n");
    let replay = sessions.terminal_with_pending(&public, terminal_response);
    assert_eq!(replay["structuredContent"]["data"]["output"], "");
    assert_eq!(
        replay["structuredContent"]["error"]["code"],
        "ProcessCancelled"
    );
}

#[test]
fn durable_terminal_output_handles_retain_their_stream_identity() {
    let task_state = test_task_state("terminal-output-streams");
    let mut sessions = PublicCommandSessions::default();
    let public = bind_test_session(&mut sessions, &task_state, "PRIVATE_OUTPUT_STREAMS");
    let raw = json!({
        "output_ref":"private-stderr",
        "output_stream":"stderr",
        "output_refs":{"stdout":"private-stdout","stderr":"private-stderr"}
    });
    let primary_stream = primary_output_stream(raw.as_object().unwrap(), "private-stderr");
    assert_eq!(primary_stream, "stderr");
    let primary = sessions.public_output_for_private("private-stderr", &public, primary_stream);
    let stdout = sessions.public_output_for_private("private-stdout", &public, "stdout");
    let stderr = sessions.public_output_for_private("private-stderr", &public, "stderr");
    let refs = sessions.output_refs_by_stream(&[stdout.clone(), stderr.clone()]);

    assert_eq!(refs["stdout"], stdout);
    assert_eq!(refs["stderr"], stderr);
    assert_eq!(primary, stderr);
}

#[test]
fn stable_runtime_and_session_errors_persist_as_lost_terminal_snapshots() {
    for error in [
        session_unavailable(),
        FacadeError::new(
            FacadeErrorCode::RuntimeUnavailable,
            "runtime unavailable",
            true,
        ),
        FacadeError::new(
            FacadeErrorCode::RuntimeProtocolMismatch,
            "protocol mismatch",
            false,
        ),
    ] {
        let terminal = execution_terminal_from_result(&error.to_mcp_result());
        assert_eq!(terminal.outcome, TerminalOutcome::Lost);
    }
}

#[test]
fn private_result_semantic_validators_fail_closed_on_consumed_field_drift() {
    let command = json!({
        "structuredContent":{
            "session_id":"private-session",
            "status":"running",
            "stdout":"",
            "stderr":"",
            "timed_out":false,
            "truncated":false,
            "exit_code":null,
            "output_ref":"private-output",
            "output_refs":{"stdout":"private-stdout","stderr":"private-stderr"}
        }
    });
    assert!(validate_private_command_result_semantics(&command, true).is_ok());
    for mut drift in [command.clone(), command.clone(), command.clone()] {
        if drift["structuredContent"]["status"] == "running" {
            drift["structuredContent"]["status"] = Value::from(7);
        } else {
            unreachable!();
        }
        assert_eq!(
            validate_private_command_result_semantics(&drift, true)
                .unwrap_err()
                .code,
            FacadeErrorCode::RuntimeCapabilityMismatch
        );
    }
    let mut missing_refs = command.clone();
    missing_refs["structuredContent"]
        .as_object_mut()
        .unwrap()
        .remove("output_refs");
    assert_eq!(
        validate_private_command_result_semantics(&missing_refs, true)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );

    let read = json!({"structuredContent":{
        "output_ref":"private-output","stream":"stdout","offset":0,
        "requested_offset":0,"limit":4096,"content":"probe","next_offset":5,"truncated":false
    }});
    assert!(validate_private_read_output_semantics(&read).is_ok());
    let mut bad_read = read;
    bad_read["structuredContent"]["next_offset"] = Value::String("five".into());
    assert_eq!(
        validate_private_read_output_semantics(&bad_read)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );
}

#[test]
fn command_exit_status_and_workspace_probe_fail_closed() {
    assert_eq!(command_public_status("exited", Some(0), false), "completed");
    assert_eq!(command_public_status("exited", Some(7), false), "failed");
    assert_eq!(command_public_status("killed", Some(7), false), "cancelled");
    assert_eq!(command_public_status("running", None, false), "running");
    assert_eq!(command_public_status("exited", None, true), "timed_out");

    let expected = PathBuf::from(r"C:\workspace-a");
    let matching = json!({
        "structuredContent":{"workspace":r"C:\workspace-a","default_cwd":"."}
    });
    let mismatch = json!({
        "structuredContent":{"workspace":r"C:\workspace-b","default_cwd":"."}
    });
    assert!(validate_workspace_context_probe(&matching, &expected).is_ok());
    assert_eq!(
        validate_workspace_context_probe(&mismatch, &expected)
            .unwrap_err()
            .code,
        FacadeErrorCode::RuntimeCapabilityMismatch
    );
}

#[cfg(windows)]
#[test]
fn workspace_probe_accepts_ntfs_short_path_alias_for_same_directory_object() {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

    fn short_path(path: &Path) -> Option<PathBuf> {
        let wide = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let needed = unsafe { GetShortPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0) };
        if needed == 0 {
            return None;
        }
        let mut buffer = vec![0u16; needed as usize];
        let written = unsafe {
            GetShortPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32)
        };
        if written == 0 {
            return None;
        }
        buffer.truncate(written as usize);
        Some(PathBuf::from(OsString::from_wide(&buffer)))
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "WeBridge Workspace Identity Alias Probe {} {nonce}",
        std::process::id()
    ));
    let other = root.with_extension("other");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&other).unwrap();

    if let Some(short) = short_path(&root) {
        if short != root {
            assert!(ordinary_workspace_paths_match(
                &root,
                &short.to_string_lossy()
            ));
            assert!(!ordinary_workspace_paths_match(
                &other,
                &short.to_string_lossy()
            ));
        }
    }

    std::fs::remove_dir_all(&root).unwrap();
    std::fs::remove_dir_all(&other).unwrap();
}

#[test]
fn public_workspace_paths_are_target_bound() {
    for denied in [
        r"C:\absolute.txt",
        r"\\server\share\file.txt",
        r"\\?\C:\verbatim.txt",
        "/posix/absolute",
        "../escape.txt",
        "sub/../../escape.txt",
        "file.txt:ads",
    ] {
        assert!(!workspace_relative_path_valid(denied), "{denied}");
    }
    for allowed in [".", "file.txt", "sub/file.txt", r"sub\file.txt"] {
        assert!(workspace_relative_path_valid(allowed), "{allowed}");
    }

    assert!(public_patch_targets_valid(
        "*** Begin Patch\n*** Update File: safe/doc.txt\n@@\n-old\n+new\n*** End Patch"
    ));
    assert!(public_patch_targets_valid(
        "*** Begin Patch\n*** Update File: safe/doc.txt\n*** Move to: safe/moved.txt\n@@\n-old\n+new\n*** End Patch"
    ));
    for denied in [
        "*** Begin Patch\n*** Update File: ../escape.txt\n@@\n-old\n+new\n*** End Patch",
        "*** Begin Patch\n*** Add File: C:\\escape.txt\n+x\n*** End Patch",
        "*** Begin Patch\n*** Delete File: \\\\server\\share\\escape.txt\n*** End Patch",
        "*** Begin Patch\n*** Update File: \\\\?\\C:\\escape.txt\n@@\n-old\n+new\n*** End Patch",
        "*** Begin Patch\n*** Update File: safe.txt:ads\n@@\n-old\n+new\n*** End Patch",
        "*** Begin Patch\n*** Update File: safe.txt\n*** Move to: ../escape.txt\n@@\n-old\n+new\n*** End Patch",
        "*** Begin Patch\n*** Unknown File: safe.txt\n*** End Patch",
    ] {
        assert!(!public_patch_targets_valid(denied), "{denied}");
    }
}

#[test]
fn ordinary_commands_are_not_classified_from_argument_substrings() {
    for command in [
        "Write-Output test",
        "Get-ChildItem D:\\project\\test",
        "echo build-result",
    ] {
        assert_eq!(
            public_task_kind("exec_command", &json!({"command":command})),
            TaskKind::ExecuteCommand,
            "{command}"
        );
    }
    assert_eq!(
        public_task_kind("exec_command", &json!({"command":"cargo test --workspace"})),
        TaskKind::Test
    );
    assert_eq!(
        public_task_kind("exec_command", &json!({"command":"npm run build"})),
        TaskKind::Build
    );
}
