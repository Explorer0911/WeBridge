use super::*;

#[derive(Debug)]
pub(super) struct FakePrivilegedExecution {
    state: RwLock<PrivilegeState>,
    starts: Mutex<Vec<ElevatedExecSpec>>,
    structured_filesystems: Mutex<Vec<AdministratorFilesystemSpec>>,
    structured_filesystem_results: Mutex<HashMap<String, AdministratorFilesystemResult>>,
    cancelled: AtomicBool,
    pub(super) complete: AtomicBool,
}

impl FakePrivilegedExecution {
    pub(super) fn active() -> Self {
        Self {
            state: RwLock::new(PrivilegeState::Active {
                broker_generation: crate::state::GenerationId::new(77),
            }),
            starts: Mutex::new(Vec::new()),
            structured_filesystems: Mutex::new(Vec::new()),
            structured_filesystem_results: Mutex::new(HashMap::new()),
            cancelled: AtomicBool::new(false),
            complete: AtomicBool::new(false),
        }
    }

    pub(super) fn set_state(&self, state: PrivilegeState) {
        *self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
    }

    pub(super) fn start_count(&self) -> usize {
        self.starts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub(super) fn structured_filesystem_count(&self) -> usize {
        self.structured_filesystems
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

impl PrivilegedExecution for FakePrivilegedExecution {
    fn state(&self) -> PrivilegeState {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn start_execute(
        &self,
        _request_id: String,
        spec: ElevatedExecSpec,
    ) -> Result<(), PrivilegedExecError> {
        let state = self.state();
        if !state.accepts_privileged_calls() {
            return Err(PrivilegedExecError::GateClosed(state));
        }
        self.cancelled.store(false, Ordering::Release);
        self.starts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(spec);
        Ok(())
    }

    fn poll_execute(
        &self,
        _request_id: String,
    ) -> Result<Option<crate::privilege::ElevatedExecResult>, PrivilegedExecError> {
        if self.cancelled.load(Ordering::Acquire) {
            return Ok(Some(crate::privilege::ElevatedExecResult {
                outcome: ElevatedExecOutcome::Cancelled,
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                stdout_truncated: false,
                stderr_truncated: false,
                truncated: false,
            }));
        }
        if self.complete.load(Ordering::Acquire) {
            let large = self
                .starts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .last()
                .is_some_and(|spec| spec.max_output_bytes > 8 * 1024);
            return Ok(Some(crate::privilege::ElevatedExecResult {
                outcome: ElevatedExecOutcome::Completed,
                exit_code: Some(0),
                stdout: if large {
                    "O".repeat(9_000)
                } else {
                    "LB012_FAKE_PRIVILEGED_OK".to_string()
                },
                stderr: if large {
                    "E".repeat(9_000)
                } else {
                    "LB012_FAKE_PRIVILEGED_ERR".to_string()
                },
                stdout_truncated: false,
                stderr_truncated: false,
                truncated: false,
            }));
        }
        Ok(None)
    }

    fn cancel_execute(&self, _request_id: String) -> Result<(), PrivilegedExecError> {
        self.cancelled.store(true, Ordering::Release);
        Ok(())
    }

    fn filesystem(
        &self,
        spec: PrivilegedFilesystemSpec,
    ) -> Result<PrivilegedFilesystemResult, PrivilegedExecError> {
        let state = self.state();
        if !state.accepts_privileged_calls() {
            return Err(PrivilegedExecError::GateClosed(state));
        }
        Ok(PrivilegedFilesystemResult {
            action: spec.action,
            path: spec.path,
            destination: spec.destination,
            content_base64: spec.content_base64,
            bytes: 0,
        })
    }

    fn structured_filesystem(
        &self,
        spec: AdministratorFilesystemSpec,
    ) -> Result<AdministratorFilesystemResult, PrivilegedExecError> {
        let state = self.state();
        if !state.accepts_privileged_calls() {
            return Err(PrivilegedExecError::GateClosed(state));
        }
        self.structured_filesystems
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(spec.clone());
        Ok(match spec.action {
            AdministratorFilesystemAction::List | AdministratorFilesystemAction::Search => {
                AdministratorFilesystemResult::Entries {
                    action: spec.action,
                    entries: Vec::new(),
                    scanned_entries: 0,
                    truncated: false,
                }
            }
            AdministratorFilesystemAction::SearchContent => {
                AdministratorFilesystemResult::ContentMatches {
                    action: spec.action,
                    matches: Vec::new(),
                    scanned_entries: 0,
                    scanned_files: 0,
                    skipped_binary_files: 0,
                    skipped_oversized_files: 0,
                    truncated: false,
                }
            }
            AdministratorFilesystemAction::Stat => AdministratorFilesystemResult::Stat {
                path: spec.path.unwrap(),
                kind: "file".into(),
                size: 0,
                modified_ms: None,
                calculated_size: spec.calculate_size,
                scanned_entries: 0,
                truncated: false,
            },
            AdministratorFilesystemAction::Read => AdministratorFilesystemResult::Read {
                path: spec.path.unwrap(),
                offset: spec.offset,
                total_bytes: 15,
                returned_bytes: 15,
                eof: true,
                encoding: "utf8".into(),
                content: "LB43_FAKE_ADMIN".into(),
            },
            AdministratorFilesystemAction::Write
            | AdministratorFilesystemAction::Copy
            | AdministratorFilesystemAction::Move
            | AdministratorFilesystemAction::Delete => {
                AdministratorFilesystemResult::Mutation {
                    action: spec.action,
                    path: spec.path.or(spec.source).unwrap(),
                    destination: spec.destination,
                    bytes: 0,
                    changed: true,
                }
            }
            AdministratorFilesystemAction::Replace | AdministratorFilesystemAction::Patch => {
                AdministratorFilesystemResult::Edit {
                    action: spec.action,
                    path: spec.path,
                    affected_files: Vec::new(),
                    sha256: (spec.action == AdministratorFilesystemAction::Replace)
                        .then(|| "0".repeat(64)),
                    changed: true,
                }
            }
            AdministratorFilesystemAction::Hash => AdministratorFilesystemResult::Hash {
                path: spec.path.unwrap(),
                algorithm: "sha256".into(),
                sha256: "0".repeat(64),
                bytes: 0,
            },
        })
    }

    fn start_structured_filesystem(
        &self,
        request_id: String,
        spec: AdministratorFilesystemSpec,
    ) -> Result<(), PrivilegedExecError> {
        let result = self.structured_filesystem(spec)?;
        self.structured_filesystem_results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(request_id, result);
        Ok(())
    }

    fn poll_structured_filesystem(
        &self,
        request_id: String,
    ) -> Result<
        Option<Result<AdministratorFilesystemResult, AdministratorFilesystemErrorCode>>,
        PrivilegedExecError,
    > {
        Ok(self
            .structured_filesystem_results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&request_id)
            .map(Ok))
    }

    fn cancel_structured_filesystem(
        &self,
        request_id: String,
    ) -> Result<(), PrivilegedExecError> {
        self.structured_filesystem_results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&request_id);
        Ok(())
    }
}

#[test]
fn workspace_authority_separates_desired_observed_and_effective_permission() {
    let fake = FakePrivilegedExecution::active();
    fake.set_state(PrivilegeState::Requested);
    let privileged: Arc<dyn PrivilegedExecution> = Arc::new(fake);
    let tasks = TaskRegistry::default();
    let workspace = temp_workspace();
    let executions =
        ExecutionRegistry::open_at(workspace.join("authority-executions.json")).unwrap();
    let scheduler = Scheduler::default();
    let control = |mode| {
        let projected =
            crate::control_plane::convergence::derive_authority(mode, &privileged.state());
        PolicyControlState {
            revision: 7,
            authority: AuthorityProjection {
                desired: projected.configured,
                effective: projected.execution,
                broker: privileged.state(),
                structured_paths: projected.structured_paths,
                reconciliation: projected.reconciliation,
            },
            work_authorized: true,
            runtime: Some(RuntimeState::Ready),
        }
    };

    let mut full = stable_success(json!({"current_task":{"state":"idle"}}), "context");
    let full_control = control(PermissionMode::Full);
    enrich_workspace_context_privilege(
        &mut full,
        &full_control,
        &tasks,
        &executions,
        &scheduler,
    );
    let full_data = &full["structuredContent"]["data"];
    assert_eq!(full_data["privilege_state"], "disabled");
    assert_eq!(full_data["authority"]["desired_permission"], "full");
    assert_eq!(full_data["authority"]["observed_privilege"], "requested");
    assert_eq!(full_data["authority"]["effective_permission"], "full");
    assert_eq!(full_data["authority"]["reconciliation"], "disable_pending");
    assert_eq!(full_data["elevated_route_available"], false);

    let mut elevated = stable_success(json!({"current_task":{"state":"idle"}}), "context");
    let elevated_control = control(PermissionMode::Elevated);
    enrich_workspace_context_privilege(
        &mut elevated,
        &elevated_control,
        &tasks,
        &executions,
        &scheduler,
    );
    let elevated_data = &elevated["structuredContent"]["data"];
    assert_eq!(elevated_data["privilege_state"], "requested");
    assert_eq!(elevated_data["authority"]["effective_permission"], "full");
    assert_eq!(
        elevated_data["authority"]["reconciliation"],
        "awaiting_authorization"
    );
    assert_eq!(elevated_data["elevated_route_available"], false);
    cleanup_test_directory(&workspace);
}

#[test]
fn elevated_exec_is_broker_only_mode_gated_cancelable_and_secret_safe() {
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
    let privileged: Arc<dyn PrivilegedExecution> = fake.clone();
    let pep = PolicyEnforcementRuntime::start_with_privilege(
        coding,
        policy(&root),
        PermissionMode::Elevated,
        privileged,
    )
    .expect("PEP with privileged route ready");
    let initialized = initialize(pep.port(), 300);
    let session = initialized.session.expect("downstream MCP session");

    let tools = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":301,"method":"tools/list","params":{}}),
    );
    let elevated_count = tools.body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|tool| tool["name"] == "elevated_exec")
        .count();
    assert_eq!(elevated_count, 1);
    let elevated_tool = tools.body["result"]["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == "elevated_exec"))
        .expect("elevated_exec tool definition");
    assert_eq!(elevated_tool["inputSchema"]["type"], "object");
    assert!(elevated_tool["inputSchema"]["properties"]["operation"].is_object());
    assert!(elevated_tool["inputSchema"]["properties"]["shell"].is_object());
    assert!(elevated_tool["inputSchema"]["properties"]["action"].is_object());
    assert!(elevated_tool["inputSchema"]["properties"]["program"].is_object());
    assert!(elevated_tool["outputSchema"]["oneOf"].is_array());
    let elevated_error_schema = elevated_tool["outputSchema"]["oneOf"]
        .as_array()
        .and_then(|branches| {
            branches
                .iter()
                .find(|branch| branch["properties"]["ok"]["const"] == Value::Bool(false))
        })
        .expect("elevated_exec exposes common error envelope branch");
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
            elevated_error_schema["properties"][field].is_object(),
            "elevated_exec error output schema lost {field}"
        );
    }
    for field in [
        "code",
        "error_code",
        "phase",
        "cause",
        "http_status",
        "message",
        "retryable",
        "rule_category",
        "remediation",
    ] {
        assert!(
            elevated_error_schema["properties"]["error"]["properties"][field].is_object(),
            "elevated_exec error diagnostics schema lost {field}"
        );
    }

    fake.set_state(PrivilegeState::AwaitingUac);
    let awaiting_tools = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":306,"method":"tools/list","params":{}}),
    );
    assert!(
        awaiting_tools.body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "elevated_exec")
    );
    fake.set_state(PrivilegeState::Active {
        broker_generation: crate::state::GenerationId::new(77),
    });
    let active_tools_same_session = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":3063,"method":"tools/list","params":{}}),
    );
    assert_eq!(active_tools_same_session.status, 200);
    assert!(
        active_tools_same_session.body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "elevated_exec")
    );

    let secret = "LB012_SYNTHETIC_PEP_SECRET";
    let reviewed_program = crate::execution::policy::reviewed_elevated_program()
        .expect("reviewed Windows diagnostic exists")
        .to_string_lossy()
        .into_owned();
    fs::write(workspace.join("whoami.exe"), b"untrusted same-name binary").unwrap();
    for (index, arguments) in [
        json!({"program":"C:/Windows/System32/cmd.exe","args":["/c","whoami"],"workdir":null,"timeout_ms":1000,"max_output_bytes":4096}),
        json!({"program":"C:/Windows/System32/WindowsPowerShell/v1.0/powershell.exe","args":["-Command",format!("Set-Content C:/ProgramData/GeminiBridge/settings.json {secret}")],"workdir":null,"timeout_ms":1000,"max_output_bytes":4096}),
        json!({"program":"C:/Windows/System32/reg.exe","args":["add","HKLM\\Software\\GeminiBridge"],"workdir":null,"timeout_ms":1000,"max_output_bytes":4096}),
        json!({"program":workspace.join("whoami.exe").to_string_lossy(),"args":["/user"],"workdir":null,"timeout_ms":1000,"max_output_bytes":4096}),
    ].into_iter().enumerate() {
        let denied = post(
            pep.port(),
            Some(&session),
            &json!({
                "jsonrpc":"2.0","id":310 + index as u64,"method":"tools/call",
                "params":{"name":"elevated_exec","arguments":arguments}
            }),
        );
        assert_tool_error(&denied, "ElevatedOperationNotReviewed");
        let structured = denied.body["result"]["structuredContent"]
            .as_object()
            .expect("elevated denial has structuredContent");
        let allowed = elevated_error_schema["properties"]
            .as_object()
            .expect("elevated error schema properties");
        assert!(
            structured.keys().all(|field| allowed.contains_key(field)),
            "elevated denial contains a top-level field rejected by outputSchema: {structured:?}"
        );
        let error = structured["error"]
            .as_object()
            .expect("elevated denial has typed error");
        let allowed_error = elevated_error_schema["properties"]["error"]["properties"]
            .as_object()
            .expect("elevated diagnostic schema properties");
        assert!(
            error.keys().all(|field| allowed_error.contains_key(field)),
            "elevated denial diagnostic contains a field rejected by outputSchema: {error:?}"
        );
        assert_eq!(error["error_code"], "Denied");
        assert_eq!(error["phase"], "policy");
        assert!(!denied.body.to_string().contains(secret));
        assert_eq!(fake.start_count(), 0, "unreviewed elevated request reached Broker");
    }

    let port = pep.port();
    let call_session = session.clone();
    let call_program = reviewed_program.clone();
    let call = thread::spawn(move || {
        post(
            port,
            Some(&call_session),
            &json!({
                "jsonrpc":"2.0",
                "id":"elevated-cancel",
                "method":"tools/call",
                "params":{
                    "name":"elevated_exec",
                    "arguments":{
                        "program":call_program,
                        "args":["/user"],
                        "workdir":null,
                        "timeout_ms":10000,
                        "max_output_bytes":4096
                    }
                }
            }),
        )
    });
    let running_deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        match pep.current_task_projection().snapshot() {
            CurrentTaskStatus::Active(ref task)
                if task.kind == TaskKind::ElevatedOperation
                    && task.state == TaskExecutionState::Running
                    && fake.start_count() == 1 =>
            {
                assert_eq!(task.summary, SafeTaskSummary::Omitted);
                assert!(!format!("{task:?}").contains(secret));
                break;
            }
            _ => {}
        }
        assert!(
            std::time::Instant::now() < running_deadline,
            "elevated call never projected Running (broker_starts={}, request_finished={})",
            fake.start_count(),
            call.is_finished()
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fake.start_count(), 1);
    let cancelled = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0",
            "method":"notifications/cancelled",
            "params":{"requestId":"elevated-cancel","reason":"LB-012 test"}
        }),
    );
    assert_eq!(cancelled.status, 202);
    let cancelled_result = call.join().unwrap();
    assert_eq!(
        cancelled_result.body["result"]["structuredContent"]["outcome"],
        "cancelled"
    );
    assert_eq!(cancelled_result.body["result"]["isError"], true);
    let cancelled_timing = pep.current_task_projection().timing_snapshot();
    assert_eq!(cancelled_timing.status, CurrentTaskStatus::Idle);
    assert_eq!(
        cancelled_timing.last_tool.as_ref().map(|tool| tool.kind),
        Some(TaskKind::ElevatedOperation)
    );

    pep.set_simulated_permission_for_test(PermissionMode::Full);
    let full_tools = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":307,"method":"tools/list","params":{}}),
    );
    assert_eq!(full_tools.status, 200);
    assert!(
        full_tools.body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "elevated_exec")
    );
    let full_denied = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":302,"method":"tools/call",
            "params":{"name":"elevated_exec","arguments":{
                "program":reviewed_program.clone(),"args":["/user"],"workdir":null,
                "timeout_ms":1000,"max_output_bytes":1024
            }}
        }),
    );
    assert_tool_error(&full_denied, "PrivilegedRouteUnavailable");
    assert_eq!(fake.start_count(), 1);
    assert_eq!(
        pep.current_task_projection().snapshot(),
        CurrentTaskStatus::Idle
    );

    pep.set_simulated_permission_for_test(PermissionMode::Edit);
    let refreshed_full_for_edit = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":3021,"method":"tools/list","params":{}}),
    );
    assert_eq!(
        refreshed_full_for_edit.status, 200,
        "permission changes must refresh the catalog without terminating the MCP session"
    );
    let edit_tools = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":3023,"method":"tools/list","params":{}}),
    );
    assert!(
        edit_tools.body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "elevated_exec")
    );
    let edit_denied = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":3024,"method":"tools/call","params":{"name":"elevated_exec","arguments":{
            "program":reviewed_program.clone(),"args":["/user"],"workdir":null,"timeout_ms":1000,"max_output_bytes":1024
        }}}),
    );
    assert_tool_error(&edit_denied, "PrivilegedRouteUnavailable");
    assert_eq!(
        pep.current_task_projection().snapshot(),
        CurrentTaskStatus::Idle
    );

    pep.set_simulated_permission_for_test(PermissionMode::Elevated);
    fake.set_state(PrivilegeState::AwaitingUac);
    let refreshed_edit_session = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":3030,"method":"tools/list","params":{}}),
    );
    assert_eq!(refreshed_edit_session.status, 200);
    let elevated_awaiting_tools = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":3032,"method":"tools/list","params":{}}),
    );
    assert!(
        elevated_awaiting_tools.body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "elevated_exec")
    );
    let awaiting = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":303,"method":"tools/call",
            "params":{"name":"elevated_exec","arguments":{
                "program":reviewed_program.clone(),"args":["/user"],"workdir":null,
                "timeout_ms":1000,"max_output_bytes":1024
            }}
        }),
    );
    assert_tool_error(&awaiting, "PrivilegedRouteUnavailable");
    assert_eq!(fake.start_count(), 1);
    assert_eq!(
        pep.current_task_projection().snapshot(),
        CurrentTaskStatus::Idle
    );

    let control_plane = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":304,"method":"tools/call",
            "params":{"name":"request_permissions","arguments":{"permission":"admin"}}
        }),
    );
    assert_tool_error(&control_plane, "CapabilityDenied");
    assert_eq!(
        pep.current_task_projection().snapshot(),
        CurrentTaskStatus::Idle
    );

    fake.set_state(PrivilegeState::Active {
        broker_generation: crate::state::GenerationId::new(78),
    });
    let active_tools = post(
        pep.port(),
        Some(&session),
        &json!({"jsonrpc":"2.0","id":3041,"method":"tools/list","params":{}}),
    );
    assert_eq!(active_tools.status, 200);
    assert!(
        active_tools.body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "elevated_exec")
    );
    fake.complete.store(true, Ordering::Release);
    let completed_started = Instant::now();
    let completed = post(
        pep.port(),
        Some(&session),
        &json!({
            "jsonrpc":"2.0","id":305,"method":"tools/call",
            "params":{"name":"elevated_exec","arguments":{
                "program":reviewed_program.clone(),"args":["/user"],"workdir":null,
                "timeout_ms":1000,"max_output_bytes":1024
            }}
        }),
    );
    let completed_round_trip = completed_started.elapsed();
    assert_eq!(
        completed.body["result"]["structuredContent"]["outcome"],
        "completed"
    );
    assert_eq!(
        completed.body["result"]["structuredContent"]["stdout"],
        "LB012_FAKE_PRIVILEGED_OK"
    );
    assert_eq!(
        completed.body["result"]["structuredContent"]["stderr"],
        "LB012_FAKE_PRIVILEGED_ERR"
    );
    assert_eq!(
        completed.body["result"]["content"][0]["text"],
        "LB012_FAKE_PRIVILEGED_OK\nLB012_FAKE_PRIVILEGED_ERR"
    );
    assert_eq!(fake.start_count(), 2);
    assert!(
        completed_round_trip < Duration::from_millis(500),
        "UI retention must not delay Broker response: {completed_round_trip:?}"
    );
    let completed_timing = pep.current_task_projection().timing_snapshot();
    assert_eq!(completed_timing.status, CurrentTaskStatus::Idle);
    assert_eq!(
        completed_timing.last_tool.as_ref().map(|tool| tool.kind),
        Some(TaskKind::ElevatedOperation)
    );

    fake.complete.store(false, Ordering::Release);
    let first_port = pep.port();
    let first_session = session.clone();
    let first_program = reviewed_program.clone();
    let first = thread::spawn(move || {
        post(
            first_port,
            Some(&first_session),
            &json!({
                "jsonrpc":"2.0","id":"serialized-first","method":"tools/call",
                "params":{"name":"elevated_exec","arguments":{
                    "program":first_program,"args":["/user"],"workdir":null,
                    "timeout_ms":5000,"max_output_bytes":1024
                }}
            }),
        )
    });
    let first_deadline = std::time::Instant::now() + Duration::from_secs(3);
    while fake.start_count() != 3 {
        assert!(
            std::time::Instant::now() < first_deadline,
            "first serialized elevated call did not start"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        pep.current_task_projection().snapshot(),
        CurrentTaskStatus::Active(ref task)
            if task.kind == TaskKind::ElevatedOperation && task.state == TaskExecutionState::Running
    ));

    let second_port = pep.port();
    let second_session = session.clone();
    let second_program = reviewed_program.clone();
    let second = thread::spawn(move || {
        post(
            second_port,
            Some(&second_session),
            &json!({
                "jsonrpc":"2.0","id":"serialized-second","method":"tools/call",
                "params":{"name":"elevated_exec","arguments":{
                    "program":second_program,"args":["/groups"],"workdir":null,
                    "timeout_ms":5000,"max_output_bytes":1024
                }}
            }),
        )
    });
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        fake.start_count(),
        3,
        "second elevated call bypassed single execution gate"
    );
    assert!(matches!(
        pep.current_task_projection().snapshot(),
        CurrentTaskStatus::Active(ref task) if task.state == TaskExecutionState::Running
    ));
    fake.complete.store(true, Ordering::Release);
    assert_eq!(
        first.join().unwrap().body["result"]["structuredContent"]["outcome"],
        "completed"
    );
    assert_eq!(
        second.join().unwrap().body["result"]["structuredContent"]["outcome"],
        "completed"
    );
    assert_eq!(fake.start_count(), 4);
    let serialized_timing = pep.current_task_projection().timing_snapshot();
    assert_eq!(serialized_timing.status, CurrentTaskStatus::Idle);
    assert_eq!(
        serialized_timing.last_tool.as_ref().map(|tool| tool.kind),
        Some(TaskKind::ElevatedOperation)
    );

    let mut coding = pep.stop().expect("PEP stop after privileged routing");
    coding.stop().expect("MCP stop after privileged routing");
    drop(coding);
    cleanup_test_directory(&workspace);
}
