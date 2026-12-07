use super::*;

#[test]
fn agent_workflow_resume_from_fresh_facade_continues_only_missing_steps() {
    let state = ResumeFixtureState::new();
    let initial_adapter = ResumeAdapter {
        catalog: compatible_catalog(),
        state: state.clone(),
        first_execution_runs: true,
    };
    let mut initial = AgentFacade::with_adapter(initial_adapter, policy()).unwrap();
    let started = initial
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({
                "action":"bugfix",
                "objective":"schema39 resume fixture",
                "path":".",
                "directory_changes":[{"action":"create_directory","path":"resume-dir"}],
                "patch":"*** Begin Patch\n*** Update File: safe/doc.txt\n@@\n-old\n+new\n*** End Patch",
                "commands":[
                    {"command":"echo first","shell":"cmd","yield_time_ms":0},
                    {"command":"echo second","shell":"cmd","yield_time_ms":1000}
                ]
            }),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&started)["state"], "running", "{started:#?}");
    assert!(
        stable_data(&started)["workflow_id"]
            .as_str()
            .is_some_and(|value| value.starts_with("lb-task-"))
    );
    assert_eq!(
        state
            .directory_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(
        state.patch_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(
        state
            .execute_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    drop(initial);

    let resumed_adapter = ResumeAdapter {
        catalog: compatible_catalog(),
        state: state.clone(),
        first_execution_runs: false,
    };
    let mut resumed = AgentFacade::with_adapter(resumed_adapter, policy()).unwrap();
    let completed = resumed
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"resume"}),
            None,
        )
        .unwrap();
    let data = stable_data(&completed);
    assert_eq!(data["action"], "resume", "{completed:#?}");
    assert_eq!(data["state"], "completed", "{completed:#?}");
    assert_eq!(
        state
            .directory_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "completed directory step was replayed"
    );
    assert_eq!(
        state.patch_calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "completed patch was replayed"
    );
    assert_eq!(
        state
            .execute_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        2,
        "resume did not execute exactly the one missing command"
    );
    assert_eq!(data["commands"].as_array().map(Vec::len), Some(2));
    assert!(
        state
            .checkpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none()
    );
}

#[test]
fn legacy_agent_workflow_failures_after_checkpoint_creation_are_terminal() {
    for stage in ["workspace", "git", "directory", "patch", "command"] {
        let state = ResumeFixtureState::new();
        *state
            .failure_stage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(stage.into());
        let adapter = ResumeAdapter {
            catalog: compatible_catalog(),
            state: state.clone(),
            first_execution_runs: false,
        };
        let mut facade = AgentFacade::with_adapter(adapter, policy()).unwrap();
        let error = facade
            .dispatch(
                PermissionMode::Full,
                "agent_workflow",
                json!({
                    "action":"bugfix",
                    "objective":"legacy terminal regression",
                    "path":".",
                    "directory_changes":[{"action":"create_directory","path":"probe-dir"}],
                    "patch":"*** Begin Patch\n*** Update File: safe/doc.txt\n@@\n-old\n+new\n*** End Patch",
                    "commands":[{"command":"echo probe","shell":"cmd","yield_time_ms":1000}]
                }),
                None,
            )
            .expect_err(stage);
        assert_eq!(error.code, FacadeErrorCode::RuntimeUnavailable, "{stage}");
        let stored: WorkflowCheckpoint = serde_json::from_value(
            state
                .checkpoint
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
                .expect("terminal checkpoint"),
        )
        .unwrap();
        assert!(stored.completed, "{stage}");
        assert_eq!(stored.current_step.as_deref(), Some("failed"), "{stage}");
        assert!(stored.next_step.is_none(), "{stage}");
        assert!(stored.current_session_id.is_none(), "{stage}");
        assert!(!stored.directory_inflight, "{stage}");
        assert!(!stored.patch_inflight, "{stage}");
        assert!(!stored.command_inflight, "{stage}");
        assert_eq!(
            stored
                .failure
                .as_ref()
                .and_then(|failure| failure.status.as_deref()),
            Some("failed"),
            "{stage}"
        );
        assert_eq!(facade.task_aggregate_snapshot()["state"], "idle", "{stage}");
    }
}

#[test]
fn background_reap_terminalizes_lost_durable_workflow_instead_of_waiting_forever() {
    let state = ResumeFixtureState::new();
    *state
        .terminal_status
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = "lost".into();
    let mut checkpoint = WorkflowCheckpoint::new(
        "workflow-lost-session".into(),
        json!({"action":"bugfix","objective":"lost session regression","path":"."}),
    );
    checkpoint.current_step = Some("command 1/1".into());
    checkpoint.next_step = Some("complete".into());
    checkpoint.command_inflight = true;
    checkpoint.current_session_id = Some("lb-session-resume-fixture".into());
    *state
        .checkpoint
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(serde_json::to_value(checkpoint).unwrap());

    let adapter = ResumeAdapter {
        catalog: compatible_catalog(),
        state: state.clone(),
        first_execution_runs: false,
    };
    let mut facade = AgentFacade::with_adapter(adapter, policy()).unwrap();
    facade.reap_command_sessions().unwrap();

    let stored: WorkflowCheckpoint = serde_json::from_value(
        state
            .checkpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .expect("terminal checkpoint retained"),
    )
    .unwrap();
    assert!(stored.completed);
    assert_eq!(stored.current_step.as_deref(), Some("failed"));
    assert!(stored.next_step.is_none());
    assert!(stored.current_session_id.is_none());
    assert!(!stored.command_inflight);
    assert_eq!(
        stored
            .failure
            .as_ref()
            .and_then(|failure| failure.status.as_deref()),
        Some("lost")
    );
    let aggregate = facade.task_aggregate_snapshot();
    assert_eq!(aggregate["state"], "idle");
    assert!(aggregate["current_workflow"].is_null());
}

#[test]
fn durable_checkpoint_omits_stdin_while_initial_execution_still_receives_it() {
    let state = ResumeFixtureState::new();
    let adapter = ResumeAdapter {
        catalog: compatible_catalog(),
        state: state.clone(),
        first_execution_runs: true,
    };
    let mut facade = AgentFacade::with_adapter(adapter, policy()).unwrap();
    let result = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({
                "action":"bugfix",
                "path":".",
                "commands":[{
                    "command":"echo stdin-probe",
                    "shell":"cmd",
                    "stdin":"SECRET_STDIN_SENTINEL",
                    "yield_time_ms":0
                }]
            }),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&result)["state"], "running");
    assert_eq!(
        state
            .last_stdin
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_deref(),
        Some("SECRET_STDIN_SENTINEL")
    );
    let stored = state
        .checkpoint
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap();
    assert!(
        stored.pointer("/arguments/commands/0/stdin").is_none(),
        "{stored:#?}"
    );
    assert_eq!(stored["redacted_stdin_command_indices"], json!([0]));
    assert!(
        !serde_json::to_string(&stored)
            .unwrap()
            .contains("SECRET_STDIN_SENTINEL")
    );
}

#[test]
fn agent_workflow_resume_fails_closed_for_uncertain_inflight_file_step() {
    let state = ResumeFixtureState::new();
    let mut checkpoint = WorkflowCheckpoint::new(
        "lb-workflow-uncertain".into(),
        json!({
            "action":"bugfix",
            "path":".",
            "patch":"*** Begin Patch\n*** Update File: safe/doc.txt\n@@\n-old\n+new\n*** End Patch"
        }),
    );
    checkpoint.patch_inflight = true;
    *state
        .checkpoint
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(serde_json::to_value(checkpoint).unwrap());
    let adapter = ResumeAdapter {
        catalog: compatible_catalog(),
        state: state.clone(),
        first_execution_runs: false,
    };
    let mut facade = AgentFacade::with_adapter(adapter, policy()).unwrap();
    let error = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"resume"}),
            None,
        )
        .expect_err("uncertain file completion must never be blindly replayed");
    assert_eq!(error.code, FacadeErrorCode::SessionUnavailable);
    assert_eq!(
        state.patch_calls.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert_eq!(
        state
            .execute_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

fn durable_task_snapshot(next_step: Option<&str>) -> Value {
    let state = ResumeFixtureState::new();
    let mut checkpoint = WorkflowCheckpoint::new_coding(
        "lb-task-settlement".into(),
        json!({"action":"bugfix","path":"."}),
        "settlement invariant".into(),
    );
    checkpoint.next_step = next_step.map(str::to_string);
    *state
        .checkpoint
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(serde_json::to_value(checkpoint).unwrap());
    AgentFacade::with_adapter(
        ResumeAdapter {
            catalog: compatible_catalog(),
            state,
            first_execution_runs: false,
        },
        policy(),
    )
    .unwrap()
    .durable_coding_task_snapshot()
    .unwrap()
}

#[test]
fn schema42_task_aggregate_waiting_is_not_idle() {
    let state = ResumeFixtureState::new();
    let mut checkpoint = WorkflowCheckpoint::new_coding(
        "lb-schema42".into(),
        json!({"action":"bugfix","path":"."}),
        "schema42".into(),
    );
    checkpoint.next_step = Some("edit".into());
    *state.checkpoint.lock().unwrap() = Some(serde_json::to_value(checkpoint).unwrap());
    let facade = AgentFacade::with_adapter(
        ResumeAdapter {
            catalog: compatible_catalog(),
            state,
            first_execution_runs: false,
        },
        policy(),
    )
    .unwrap();
    let aggregate = facade.task_aggregate_snapshot();
    assert_eq!(aggregate["state"], "waiting");
    assert_eq!(aggregate["current_workflow"]["state"], "waiting");
    assert!(aggregate.get("current_command").is_none());
}

#[test]
fn schema42_command_summary_is_status_derived() {
    assert_eq!(command_summary("running"), "Command running");
    assert_eq!(command_summary("completed"), "Command completed");
    assert_ne!(command_summary("running"), command_summary("completed"));
}

#[test]
fn schema42_command_kill_leaves_workflow_waiting() {
    let mut checkpoint = WorkflowCheckpoint::new_coding(
        "lb-kill".into(),
        json!({"action":"bugfix"}),
        "kill".into(),
    );
    checkpoint.current_session_id = Some("s1".into());
    checkpoint.command_inflight = true;
    checkpoint.next_step = None;
    checkpoint.settle_command_kill("s1");
    assert!(checkpoint.current_session_id.is_none());
    assert!(!checkpoint.command_inflight);
    assert_eq!(checkpoint.next_step.as_deref(), Some("verify"));
    assert!(!checkpoint.completed);
}

#[test]
fn schema41_durable_task_waiting_requires_next_step() {
    let snapshot = durable_task_snapshot(Some("edit"));
    assert_eq!(
        (&snapshot["state"], &snapshot["completed"]),
        (&json!("waiting"), &json!(false))
    );
}

#[test]
fn schema41_durable_task_without_next_step_settles_completed() {
    let snapshot = durable_task_snapshot(None);
    assert_eq!(
        (&snapshot["state"], &snapshot["completed"]),
        (&json!("completed"), &json!(true))
    );
}

#[test]
fn schema41_phased_coding_task_keeps_one_identity_and_resume_never_replays_effects() {
    let state = ResumeFixtureState::new();
    let adapter = ResumeAdapter {
        catalog: compatible_catalog(),
        state: state.clone(),
        first_execution_runs: false,
    };
    let mut facade = AgentFacade::with_adapter(adapter, policy()).unwrap();
    let prepared = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({
                "action":"bugfix",
                "phase":"prepare",
                "objective":"schema41 durable coding task",
                "path":"."
            }),
            None,
        )
        .unwrap();
    let task_id = stable_data(&prepared)["task_id"]
        .as_str()
        .expect("prepare task id")
        .to_string();
    assert!(task_id.starts_with("lb-task-"));
    assert_eq!(stable_data(&prepared)["state"], "prepared");
    assert_eq!(prepared["structuredContent"]["task_id"], task_id);

    let resumed_prepare = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"resume"}),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&resumed_prepare)["task_id"], task_id);
    assert_eq!(stable_data(&resumed_prepare)["state"], "prepared");
    assert_eq!(
        state
            .execute_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert_eq!(
        state.patch_calls.load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    let edited = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({
                "action":"bugfix",
                "phase":"edit",
                "task_id":task_id,
                "expected_files":{"safe/doc.txt":"a".repeat(64)},
                "patch":"*** Begin Patch\n*** Update File: safe/doc.txt\n@@\n-old\n+new\n*** End Patch"
            }),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&edited)["task_id"], task_id);
    assert_eq!(stable_data(&edited)["next_step"], "verify");

    let verified = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"bugfix","phase":"verify","task_id":task_id}),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&verified)["task_id"], task_id);
    assert_eq!(stable_data(&verified)["next_step"], "persist");
    assert_eq!(
        state
            .execute_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    let persisted = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"bugfix","phase":"persist","task_id":task_id}),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&persisted)["state"], "persisted");
    assert_eq!(stable_data(&persisted)["completed"], true);

    let resumed_terminal = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"resume"}),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&resumed_terminal)["state"], "persisted");
    assert_eq!(stable_data(&resumed_terminal)["task_id"], task_id);
    assert_eq!(
        state
            .execute_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert_eq!(
        state.patch_calls.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    let checkpoint = state
        .checkpoint
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("terminal coding checkpoint remains durable");
    assert_eq!(checkpoint["completed"], true);
    assert_eq!(checkpoint["workflow_id"], task_id);
}

#[test]
fn schema41_phased_coding_task_rejects_skipped_verify_or_persist() {
    let state = ResumeFixtureState::new();
    let adapter = ResumeAdapter {
        catalog: compatible_catalog(),
        state,
        first_execution_runs: false,
    };
    let mut facade = AgentFacade::with_adapter(adapter, policy()).unwrap();
    let prepared = facade.dispatch(
        PermissionMode::Full,
        "agent_workflow",
        json!({"action":"bugfix","phase":"prepare","objective":"strict phase order","path":"."}),
        None,
    ).unwrap();
    let task_id = stable_data(&prepared)["task_id"]
        .as_str()
        .unwrap()
        .to_string();
    for phase in ["verify", "persist"] {
        let error = facade
            .dispatch(
                PermissionMode::Full,
                "agent_workflow",
                json!({"action":"bugfix","phase":phase,"task_id":task_id}),
                None,
            )
            .unwrap_err();
        assert_eq!(error.code, FacadeErrorCode::SessionUnavailable);
    }
    facade.dispatch(
        PermissionMode::Full,
        "agent_workflow",
        json!({
            "action":"bugfix","phase":"edit","task_id":task_id,
            "expected_files":{"safe/doc.txt":"a".repeat(64)},
            "patch":"*** Begin Patch\n*** Update File: safe/doc.txt\n@@\n-old\n+new\n*** End Patch"
        }),
        None,
    ).unwrap();
    let error = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"bugfix","phase":"persist","task_id":task_id}),
            None,
        )
        .unwrap_err();
    assert_eq!(error.code, FacadeErrorCode::SessionUnavailable);
}

#[test]
fn schema41_stale_schema39_client_can_complete_durable_coding_task() {
    let state = ResumeFixtureState::new();
    let adapter = ResumeAdapter {
        catalog: compatible_catalog(),
        state: state.clone(),
        first_execution_runs: false,
    };
    let mut facade = AgentFacade::with_adapter(adapter, policy()).unwrap();

    let prepared = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"bugfix","objective":"stale projection compatibility","path":"."}),
            None,
        )
        .unwrap();
    let task_id = stable_data(&prepared)["task_id"]
        .as_str()
        .expect("compat prepare task id")
        .to_string();
    assert_eq!(stable_data(&prepared)["state"], "prepared");

    let edited = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({
                "action":"bugfix",
                "patch":"*** Begin Patch\n*** Update File: safe/doc.txt\n@@\n-old\n+new\n*** End Patch"
            }),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&edited)["task_id"], task_id);
    assert_eq!(stable_data(&edited)["next_step"], "verify");
    assert_eq!(
        state.patch_calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "coding edit uses internal adapter path rather than legacy patch counter"
    );

    let verified = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"resume"}),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&verified)["task_id"], task_id);
    assert_eq!(stable_data(&verified)["next_step"], "persist");

    let persisted = facade
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"resume"}),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&persisted)["task_id"], task_id);
    assert_eq!(stable_data(&persisted)["state"], "persisted");
    assert_eq!(stable_data(&persisted)["completed"], true);
    assert_eq!(
        state
            .execute_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[test]
fn schema41_stale_schema39_resume_rechecks_verify_policy_in_edit_mode() {
    let state = ResumeFixtureState::new();
    let adapter = ResumeAdapter {
        catalog: compatible_catalog(),
        state: state.clone(),
        first_execution_runs: false,
    };
    let mut facade = AgentFacade::with_adapter(adapter, policy()).unwrap();
    let prepared = facade
        .dispatch(
            PermissionMode::Edit,
            "agent_workflow",
            json!({"action":"bugfix","objective":"edit mode stale projection","path":"."}),
            None,
        )
        .unwrap();
    let task_id = stable_data(&prepared)["task_id"]
        .as_str()
        .unwrap()
        .to_string();
    let edited = facade
        .dispatch(
            PermissionMode::Edit,
            "agent_workflow",
            json!({
                "action":"bugfix",
                "patch":"*** Begin Patch\n*** Update File: safe/doc.txt\n@@\n-old\n+new\n*** End Patch"
            }),
            None,
        )
        .unwrap();
    assert_eq!(stable_data(&edited)["task_id"], task_id);
    let error = facade
        .dispatch(
            PermissionMode::Edit,
            "agent_workflow",
            json!({"action":"resume"}),
            None,
        )
        .expect_err("resume must not bypass verify ProcessExec policy in Edit mode");
    assert_eq!(error.code, FacadeErrorCode::CapabilityDenied);
    assert_eq!(
        state
            .execute_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[test]
fn schema41_incomplete_checkpoint_cannot_be_overwritten_by_unrelated_workflow() {
    let state = ResumeFixtureState::new();
    let mut c = WorkflowCheckpoint::new_coding(
        "lb-task-existing".into(),
        json!({"action":"bugfix","path":"."}),
        "existing".into(),
    );
    c.git_before = Some(json!({"is_repo":true,"repository_root":".","head":"HEAD-STABLE"}));
    *state.checkpoint.lock().unwrap() = Some(serde_json::to_value(&c).unwrap());
    let mut f = AgentFacade::with_adapter(
        ResumeAdapter {
            catalog: compatible_catalog(),
            state: state.clone(),
            first_execution_runs: false,
        },
        policy(),
    )
    .unwrap();
    let e = f
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"custom","commands":[{"command":"echo unrelated","shell":"cmd"}]}),
            None,
        )
        .unwrap_err();
    assert_eq!(e.code, FacadeErrorCode::SessionUnavailable);
    let stored: WorkflowCheckpoint =
        serde_json::from_value(state.checkpoint.lock().unwrap().clone().unwrap()).unwrap();
    assert_eq!(stored.workflow_id, "lb-task-existing");
    assert_eq!(
        state
            .execute_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[test]
fn schema41_resume_rejects_changed_git_head_before_side_effects() {
    let state = ResumeFixtureState::new();
    let mut c = WorkflowCheckpoint::new_coding(
        "lb-task-stale".into(),
        json!({"action":"bugfix","path":"."}),
        "stale".into(),
    );
    c.git_before = Some(json!({"is_repo":true,"repository_root":".","head":"HEAD-OLD"}));
    *state.checkpoint.lock().unwrap() = Some(serde_json::to_value(&c).unwrap());
    *state.git_head.lock().unwrap() = "HEAD-NEW".into();
    let mut f = AgentFacade::with_adapter(
        ResumeAdapter {
            catalog: compatible_catalog(),
            state: state.clone(),
            first_execution_runs: false,
        },
        policy(),
    )
    .unwrap();
    let e = f
        .dispatch(
            PermissionMode::Full,
            "agent_workflow",
            json!({"action":"resume"}),
            None,
        )
        .unwrap_err();
    assert_eq!(e.code, FacadeErrorCode::FileChanged);
    assert_eq!(
        state
            .execute_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[test]
fn schema41_workspace_context_projects_durable_task_truth() {
    let state = ResumeFixtureState::new();
    let mut c = WorkflowCheckpoint::new_coding(
        "lb-task-context".into(),
        json!({"action":"bugfix","path":"."}),
        "context".into(),
    );
    c.git_before = Some(json!({"is_repo":true,"repository_root":".","head":"HEAD-STABLE"}));
    *state.checkpoint.lock().unwrap() = Some(serde_json::to_value(&c).unwrap());
    let mut f = AgentFacade::with_adapter(
        ResumeAdapter {
            catalog: compatible_catalog(),
            state,
            first_execution_runs: false,
        },
        policy(),
    )
    .unwrap();
    let r = f
        .dispatch(PermissionMode::Full, "workspace_context", json!({}), None)
        .unwrap();
    let d = stable_data(&r);
    let task = &d["current_task"];
    assert_eq!(task["task_id"], "lb-task-context");
    assert_eq!(task["state"], "waiting");
    assert_eq!(task["next_step"], "edit");
}

#[test]
fn schema41_stderr_pages_share_one_sanitized_public_byte_space() {
    let body = (1..=100)
        .map(|n| format!("ERR-{n}"))
        .collect::<Vec<_>>()
        .join("_x000D__x000A_");
    let raw = json!({"structuredContent":{"content":format!("#< CLIXML\r\n<Objs><S S=\"Error\">{body}</S></Objs>")}});
    let expected = public_command_stderr(
        raw.pointer("/structuredContent/content")
            .unwrap()
            .as_str()
            .unwrap(),
    );
    let mut offset = 0u64;
    let mut rebuilt = String::new();
    loop {
        let page = public_stderr_page(&raw, "lb-output-stderr", offset, 50).unwrap();
        let data = stable_data(&page);
        assert_eq!(data["offset"].as_u64(), Some(offset));
        rebuilt.push_str(data["content"].as_str().unwrap());
        if let Some(next) = data["next_offset"].as_u64() {
            assert!(next > offset);
            offset = next;
        } else {
            assert_eq!(data["total_bytes"].as_u64(), Some(expected.len() as u64));
            break;
        }
    }
    assert_eq!(rebuilt, expected);
}

#[test]
fn schema41_private_patch_errors_keep_canonical_conflict_codes() {
    for (code, expected) in [
        ("PATCH_CONTEXT_NOT_FOUND", FacadeErrorCode::PatchConflict),
        ("PATCH_CONTEXT_AMBIGUOUS", FacadeErrorCode::AmbiguousMatch),
        ("PATCH_CONFLICT", FacadeErrorCode::FileChanged),
    ] {
        let raw = json!({"structuredContent":{"error":{"code":code}},"isError":true});
        assert_eq!(normalize_private_error(&raw).code, expected);
    }
}

#[test]
fn schema41_workflow_workdir_and_wait_budget_are_discoverable() {
    let workflow = public_tool_schema("agent_workflow");
    let wd=workflow["inputSchema"]["properties"]["commands"]["items"]["properties"]["workdir"]["description"].as_str().unwrap_or_default();
    assert!(
        wd.contains("agent_workflow.path")
            && wd.contains("selected project")
            && wd.contains("Do not repeat")
    );
    let control = public_tool_schema("command_control");
    let wait = control["inputSchema"]["properties"]["wait_ms"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(wait.contains("1000ms") && wait.contains("end-to-end"));
    assert_eq!(
        command_control_transport_timeout(500),
        std::time::Duration::from_millis(1000)
    );
}

#[test]
fn schema49_workflow_workdir_is_resolved_once_from_the_selected_project() {
    let adapter = FakeAdapter::new(compatible_catalog());
    assert_eq!(
        resolve_project_workdir(&adapter, "project/app", "tests")
            .unwrap()
            .to_string_lossy(),
        "project/app/tests"
    );
    assert_eq!(
        resolve_project_workdir(&adapter, "project/app", ".")
            .unwrap()
            .to_string_lossy(),
        "project/app/."
    );
    assert_eq!(
        resolve_project_workdir(&adapter, "project/app", r"D:\\outside"),
        Err(FacadeError::new(
            FacadeErrorCode::WorkspaceDenied,
            "工作区路径参数无效",
            false,
        ))
    );
}

#[test]
fn schema41_common_result_envelope_is_stable_for_success_and_error() {
    let success = stable_success(json!({"state":"completed","task_id":"lb-task-1"}), "done");
    let structured = &success["structuredContent"];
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
            structured.get(field).is_some(),
            "missing success envelope field {field}"
        );
    }
    assert_eq!(structured["ok"], true);
    assert!(structured["error"].is_null());

    let command = stable_success(
        json!({"status":"running","output_refs":{"stdout":"lb-output-a"}}),
        "running",
    );
    assert_eq!(
        command["structuredContent"]["output_refs"],
        json!(["lb-output-a"])
    );
    assert_eq!(
        command["structuredContent"]["data"]["output_refs"]["stdout"],
        "lb-output-a"
    );

    let error =
        FacadeError::new(FacadeErrorCode::FileChanged, "changed", false).to_mcp_result();
    let structured = &error["structuredContent"];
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
            structured.get(field).is_some(),
            "missing error envelope field {field}"
        );
    }
    assert_eq!(structured["ok"], false);
    assert!(structured["data"].is_null());
    assert_eq!(structured["error"]["code"], "FileChanged");
}
