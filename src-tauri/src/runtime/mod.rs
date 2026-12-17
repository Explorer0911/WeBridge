#[cfg(windows)]
mod windows_supervisor;

#[cfg(windows)]
pub use windows_supervisor::{
    BoundedCommandOutput, ManagedProcessSpec, ProcessGeneration, ProcessSnapshot,
    SnapshotDisposition, StopDisposition, SupervisorError, WindowsProcessSupervisor,
    classify_persisted_snapshot, run_bounded_command,
};

#[cfg(windows)]
pub(crate) use windows_supervisor::spawn_in_kill_on_close_job;
