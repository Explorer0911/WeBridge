#[cfg(windows)]
mod autostart;
mod startup_mode;
mod folder_picker;
mod elevation;
#[cfg(windows)]
mod single_instance;
mod update;

pub use startup_mode::StartupMode;
pub(crate) use folder_picker::pick_windows_workspace_folder;
pub(crate) use elevation::current_process_is_elevated;
#[cfg(windows)]
pub use autostart::{AutostartError, AutostartManager, CURRENT_USER_RUN_KEY, WEBRIDGE_RUN_VALUE};
#[cfg(windows)]
pub use single_instance::{SingleInstanceAcquire, SingleInstanceError, SingleInstanceGuard};
pub use update::{GitHubReleaseSource, ReleaseSource, UpdateChecker, UpdateFetchError};
