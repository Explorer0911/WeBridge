use super::*;

fn temp_path(label: &str) -> PathBuf {
    env::temp_dir().join(format!(
        "webridge-execution-registry-{label}-{}-{}.json",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ))
}

fn terminal(outcome: TerminalOutcome) -> ExecutionTerminal {
    ExecutionTerminal {
        outcome,
        exit_code: (outcome == TerminalOutcome::Failed).then_some(7),
        signal: None,
        output_refs: Vec::new(),
        error_code: None,
        completed_at_ms: now_unix_ms(),
    }
}

#[test]
fn execution_is_born_owned_and_workflow_transfer_requires_orphaning() {
    let path = temp_path("owned-workflow");
    let registry = ExecutionRegistry::open_at(path.clone()).unwrap();
    let task = TaskId::new("workflow");
    let public = PublicSessionId::new("workflow-command");
    let original = McpSessionId::new("original");
    let next = McpSessionId::new("next");
    let started = registry
        .start_owned(task.clone(), public.clone(), Some(original.clone()))
        .unwrap();
    assert_eq!(
        registry
            .execution_for_public_session(&public)
            .unwrap()
            .owner_session,
        Some(original.clone())
    );
    assert!(matches!(
        registry.transfer_orphaned_workflow_executions(&task, &next),
        Err(ExecutionRegistryError::OwnerConflict { .. })
    ));
    registry.orphan_owned_by(&original).unwrap();
    registry
        .transfer_orphaned_workflow_executions(&task, &next)
        .unwrap();
    assert_eq!(
        registry
            .execution_for_public_session(&public)
            .unwrap()
            .owner_session,
        Some(next)
    );
    registry
        .finish(&started.execution_id, terminal(TerminalOutcome::Cancelled))
        .unwrap();
    let _ = fs::remove_file(path);
}

#[test]
fn multiple_executions_run_without_a_single_current_slot() {
    let path = temp_path("multiple");
    let registry = ExecutionRegistry::open_at(path.clone()).unwrap();
    let a = registry
        .start(TaskId::new("task-a"), PublicSessionId::new("session-a"))
        .unwrap();
    let b = registry
        .start(TaskId::new("task-b"), PublicSessionId::new("session-b"))
        .unwrap();
    assert_eq!(registry.running().len(), 2);
    registry
        .finish(&b, terminal(TerminalOutcome::Completed))
        .unwrap();
    assert_eq!(registry.running().len(), 1);
    assert_eq!(registry.running()[0].id, a);
    let _ = fs::remove_file(path);
}

#[test]
fn execution_has_exactly_one_terminal_outcome() {
    let path = temp_path("terminal-once");
    let registry = ExecutionRegistry::open_at(path.clone()).unwrap();
    let execution = registry
        .start(TaskId::new("task"), PublicSessionId::new("session"))
        .unwrap();
    registry
        .bind_runtime_handle(&execution, RuntimeCommandHandle::new("runtime-session"))
        .unwrap();
    registry
        .finish(&execution, terminal(TerminalOutcome::Completed))
        .unwrap();
    let record = registry
        .execution_for_public_session(&PublicSessionId::new("session"))
        .unwrap();
    assert!(
        record.runtime_handle.is_none(),
        "terminal execution must not retain a private runtime resource handle"
    );
    assert_eq!(
        registry.finish(&execution, terminal(TerminalOutcome::Failed)),
        Err(ExecutionRegistryError::AlreadyTerminal {
            execution_id: execution,
            outcome: TerminalOutcome::Completed,
        })
    );
    let _ = fs::remove_file(path);
}

#[test]
fn runtime_restart_converges_every_unfinished_execution_to_lost() {
    let path = temp_path("restart-lost");
    {
        let registry = ExecutionRegistry::open_at(path.clone()).unwrap();
        registry
            .start(TaskId::new("task-a"), PublicSessionId::new("session-a"))
            .unwrap();
        registry
            .start(TaskId::new("task-b"), PublicSessionId::new("session-b"))
            .unwrap();
    }
    let reopened = ExecutionRegistry::open_at(path.clone()).unwrap();
    assert!(reopened.running().is_empty());
    let state = reopened
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .state
        .clone();
    assert!(state.executions.iter().all(|execution| matches!(
        execution.state,
        ExecutionState::Terminal(ExecutionTerminal {
            outcome: TerminalOutcome::Lost,
            ..
        })
    )));
    let _ = fs::remove_file(path);
}

#[test]
fn active_execution_capacity_is_bounded_and_terminal_capacity_is_reusable() {
    let path = temp_path("active-capacity");
    let registry = ExecutionRegistry::open_at(path.clone()).unwrap();
    let mut executions = Vec::new();
    for index in 0..MAX_ACTIVE_EXECUTIONS {
        executions.push(
            registry
                .start(
                    TaskId::new(format!("task-{index}")),
                    PublicSessionId::new(format!("session-{index}")),
                )
                .unwrap(),
        );
    }
    assert_eq!(
        registry.start(
            TaskId::new("overflow-task"),
            PublicSessionId::new("overflow-session"),
        ),
        Err(ExecutionRegistryError::CapacityExceeded)
    );
    registry
        .finish(&executions[0], terminal(TerminalOutcome::Completed))
        .unwrap();
    registry
        .start(
            TaskId::new("replacement-task"),
            PublicSessionId::new("replacement-session"),
        )
        .unwrap();
    let _ = fs::remove_file(path);
}

#[test]
fn execution_owner_cannot_be_rebound_to_another_mcp_session() {
    let path = temp_path("owner");
    let registry = ExecutionRegistry::open_at(path.clone()).unwrap();
    let execution = registry
        .start(TaskId::new("task"), PublicSessionId::new("public"))
        .unwrap();
    registry
        .bind_owner(&execution, McpSessionId::new("mcp-a"))
        .unwrap();
    assert!(matches!(
        registry.bind_owner(&execution, McpSessionId::new("mcp-b")),
        Err(ExecutionRegistryError::OwnerConflict { .. })
    ));
    let _ = fs::remove_file(path);
}

#[test]
fn disconnected_execution_can_be_adopted_before_orphan_ttl() {
    let path = temp_path("orphan-adopt");
    let registry = ExecutionRegistry::open_at(path.clone()).unwrap();
    let public = PublicSessionId::new("public");
    let started = registry
        .start_with_adoption(TaskId::new("task"), public.clone())
        .unwrap();
    let execution = started.execution_id;
    let original = McpSessionId::new("mcp-a");
    registry.bind_owner(&execution, original.clone()).unwrap();
    assert_eq!(registry.orphan_owned_by(&original).unwrap(), 1);
    let orphan = registry.execution_for_public_session(&public).unwrap();
    assert_eq!(orphan.owner_session, None);
    assert!(orphan.orphaned_at_ms.is_some());

    let adopted = registry
        .adopt_owner(&public, &started.adoption_token, McpSessionId::new("mcp-b"))
        .unwrap();
    assert_eq!(
        adopted.execution.owner_session,
        Some(McpSessionId::new("mcp-b"))
    );
    assert_eq!(adopted.execution.orphaned_at_ms, None);
    let _ = fs::remove_file(path);
}

#[test]
fn active_owner_and_wrong_token_cannot_adopt_execution() {
    let path = temp_path("adoption-denied");
    let registry = ExecutionRegistry::open_at(path.clone()).unwrap();
    let public = PublicSessionId::new("public");
    let started = registry
        .start_with_adoption(TaskId::new("task"), public.clone())
        .unwrap();
    let original = McpSessionId::new("mcp-a");
    registry
        .bind_owner(&started.execution_id, original.clone())
        .unwrap();
    assert!(matches!(
        registry.adopt_owner(&public, &started.adoption_token, McpSessionId::new("mcp-b")),
        Err(ExecutionRegistryError::OwnerConflict { .. })
    ));
    registry.orphan_owned_by(&original).unwrap();
    assert!(matches!(
        registry.adopt_owner(
            &public,
            &AdoptionToken::new("wrong"),
            McpSessionId::new("mcp-b")
        ),
        Err(ExecutionRegistryError::AdoptionDenied)
    ));
    let _ = fs::remove_file(path);
}

#[test]
fn orphan_ttl_converges_execution_exactly_once_to_lost() {
    let path = temp_path("orphan-expiry");
    let registry = ExecutionRegistry::open_at(path.clone()).unwrap();
    let public = PublicSessionId::new("public");
    let execution = registry.start(TaskId::new("task"), public.clone()).unwrap();
    let owner = McpSessionId::new("mcp-a");
    registry.bind_owner(&execution, owner.clone()).unwrap();
    registry.orphan_owned_by(&owner).unwrap();
    let orphaned_at = registry
        .execution_for_public_session(&public)
        .unwrap()
        .orphaned_at_ms
        .unwrap();
    assert_eq!(
        registry
            .reap_stale(orphaned_at + EXECUTION_ORPHAN_TTL_MS)
            .unwrap(),
        vec![execution.clone()]
    );
    assert!(matches!(
        registry
            .execution_for_public_session(&public)
            .unwrap()
            .state,
        ExecutionState::Terminal(ExecutionTerminal {
            outcome: TerminalOutcome::Lost,
            ..
        })
    ));
    assert!(
        registry
            .reap_stale(orphaned_at + EXECUTION_ORPHAN_TTL_MS + 1)
            .unwrap()
            .is_empty()
    );
    let _ = fs::remove_file(path);
}

#[test]
fn runtime_command_handle_has_one_execution_owner() {
    let path = temp_path("runtime-handle-owner");
    let registry = ExecutionRegistry::open_at(path.clone()).unwrap();
    let first = registry
        .start(TaskId::new("task-a"), PublicSessionId::new("public-a"))
        .unwrap();
    let second = registry
        .start(TaskId::new("task-b"), PublicSessionId::new("public-b"))
        .unwrap();
    let handle = RuntimeCommandHandle::new("runtime-session");

    registry
        .bind_runtime_handle(&first, handle.clone())
        .unwrap();
    registry
        .bind_runtime_handle(&first, handle.clone())
        .unwrap();
    assert_eq!(
        registry.bind_runtime_handle(&second, handle.clone()),
        Err(ExecutionRegistryError::RuntimeHandleCollision(handle))
    );
    let record = registry
        .execution_for_public_session(&PublicSessionId::new("public-a"))
        .unwrap();
    assert_eq!(
        record.runtime_handle.as_ref().unwrap().as_str(),
        "runtime-session"
    );
    assert!(
        !serde_json::to_string(&record)
            .unwrap()
            .contains("runtime-session")
    );
    let _ = fs::remove_file(path);
}
