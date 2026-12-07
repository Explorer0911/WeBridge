use super::*;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};

#[cfg(windows)]
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(process_handle: HANDLE) -> i32;
    fn NtResumeProcess(process_handle: HANDLE) -> i32;
}

#[cfg(windows)]
struct SuspendedProcess {
    handle: HANDLE,
}

#[cfg(windows)]
impl SuspendedProcess {
    fn suspend(pid: u32) -> Self {
        let handle = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid) };
        assert!(
            !handle.is_null(),
            "OpenProcess(PROCESS_SUSPEND_RESUME) failed for {pid}"
        );
        let status = unsafe { NtSuspendProcess(handle) };
        assert_eq!(
            status, 0,
            "NtSuspendProcess failed with NTSTATUS {status:#x}"
        );
        Self { handle }
    }
}

#[cfg(windows)]
impl Drop for SuspendedProcess {
    fn drop(&mut self) {
        unsafe {
            let _ = NtResumeProcess(self.handle);
            let _ = CloseHandle(self.handle);
        }
    }
}

#[test]
fn schema40_health_probe_remains_authenticated_while_facade_lock_is_held() {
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
        .expect("PEP ready");
    let session = initialize(pep.port(), 819)
        .session
        .expect("lock contention test session");
    let facade_guard = pep.guard.as_ref().unwrap().lock().unwrap();
    let started = Instant::now();
    let health = pep
        .coding_runtime_health()
        .expect("independent authenticated health probe")
        .expect("health is available");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(
        health.state,
        crate::mcp::facade::CodingRuntimeHealthState::Ready
    );
    assert!(health.authenticated_mcp);
    let snapshot = public_tool_call(
        pep.port(),
        &session,
        820,
        "task_control",
        json!({"action":"get"}),
    );
    assert_eq!(
        snapshot.body["result"]["structuredContent"]["data"]["availability"], "stale",
        "facade lock contention must be explicit rather than fabricating a live projection: {:#?}",
        snapshot.body
    );
    assert_eq!(
        snapshot.body["result"]["structuredContent"]["data"]["current_activity"],
        Value::Null
    );
    drop(facade_guard);
    let mut coding = pep.stop().expect("PEP stop after independent health probe");
    coding
        .stop()
        .expect("MCP stop after independent health probe");
    cleanup_test_directory(&workspace);
}

#[cfg(windows)]
#[test]
fn schema40_real_root_process_alive_but_mcp_unresponsive_is_not_ready() {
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
    let coding_pid = coding.process_snapshot().pid;
    let pep = PolicyEnforcementRuntime::start(coding, policy(&root), PermissionMode::Full)
        .expect("PEP ready");
    let suspended = SuspendedProcess::suspend(coding_pid);
    assert_eq!(pep.upstream_root_is_running().unwrap(), Some(true));
    let started = Instant::now();
    let health = pep
        .coding_runtime_health()
        .expect("bounded health probe")
        .expect("health state");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "health probe exceeded bound: {:?}",
        started.elapsed()
    );
    assert_ne!(
        health.state,
        crate::mcp::facade::CodingRuntimeHealthState::Ready
    );
    assert!(!health.authenticated_mcp);
    assert!(
        health.root_process_alive,
        "suspended MCP root must still be alive"
    );
    drop(suspended);
    let ready_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let health = pep.coding_runtime_health().unwrap().unwrap();
        if health.state == crate::mcp::facade::CodingRuntimeHealthState::Ready
            && health.authenticated_mcp
        {
            break;
        }
        assert!(
            Instant::now() < ready_deadline,
            "MCP did not recover after resume: {health:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let mut coding = pep.stop().expect("PEP stop after suspended MCP test");
    coding.stop().expect("MCP stop after suspended MCP test");
    cleanup_test_directory(&workspace);
}
