use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager};

use super::error::{UiError, UiResult};
use crate::app::{
    AutostartManager, DesktopLifecycle, DesktopRuntimeReconcileError, DesktopRuntimeStartError,
    STARTUP_PROFILE_FILE_NAME, StartupProfileStore, manual_stop_services,
};
use crate::control_plane::convergence::{
    AuthorityReconciliation, DesiredWorkspace, ServiceIntent,
    StructuredPathAuthority,
};
use crate::control_plane::snapshot::{
    ControlPlaneSnapshot, EffectiveAvailability, ProjectionAvailability, ProjectionSection,
    TaskAggregate,
};
use crate::control_plane::update::UpdateStartError;
use crate::credentials::{CredentialStore, SecretString, WindowsCredentialStore};
use crate::domain::{
    ErrorCategory, ExecutionState, LifecycleState, OperationError, TerminalOutcome,
    UpdateCheckTrigger, UpdateLifecycle,
};
use crate::mcp::ProductionRuntimeConfig;
use crate::settings::{AppData, SettingsStore};
#[cfg(test)]
use crate::state::{CurrentTaskStatus, TaskExecutionState};
use crate::state::{
    PermissionMode, PrivilegeFault, PrivilegeState, RuntimeComponent, RuntimeFault, RuntimeState,
    TaskKind,
};
use crate::workspace::{WorkspaceId, WorkspaceValidator};
use windows_sys::Win32::UI::Shell::ShellExecuteW;

mod consent;
mod projection;

pub use consent::AdminConsentChallenge;
use consent::{
    begin_admin_consent_challenge, cancel_admin_consent_challenge, confirm_admin_consent_challenge,
    consume_confirmed_admin_consent, reset_admin_consent,
};
pub use projection::{MainProjection, OpenReleaseProjection, UiWorkspaceProjection, UpdateProjection};
use projection::{get_main_projection_blocking, release_projection, update_projection, update_start_error};

#[tauri::command]
pub async fn get_main_projection(app: AppHandle) -> UiResult<MainProjection> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<MainProjection> {
        let lifecycle = app.state::<DesktopLifecycle>();
        get_main_projection_blocking(&lifecycle)
    })
    .await
    .map_err(|_| UiError::internal("Ui.ProjectionJoinFailed", "主控状态后台任务异常"))?
    .map_err(UiError::from_string)
}

#[tauri::command]
pub async fn wait_main_projection_change(since_revision: u64, app: AppHandle) -> UiResult<u64> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<u64> {
        let lifecycle = app.state::<DesktopLifecycle>();
        Ok(lifecycle.wait_projection_change_after(since_revision))
    })
    .await
    .map_err(|_| UiError::internal("Ui.ProjectionWaitJoinFailed", "状态唤醒后台任务异常"))?
    .map_err(UiError::from_string)
}

#[tauri::command]
pub async fn ui_ready(app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        let lifecycle = app.state::<DesktopLifecycle>();
        Ok(lifecycle
            .start_staged_foreground_after_ui_ready()
            .map(|_| ())
            .map_err(|_| "无法启动后台服务".to_string())?)
    })
    .await
    .map_err(|_| UiError::internal("Ui.ReadyJoinFailed", "界面就绪后台任务异常"))?
    .map_err(UiError::from_string)
}

#[tauri::command]
pub async fn retry_update_check(app: AppHandle) -> UiResult<UpdateProjection> {
    tauri::async_runtime::spawn_blocking(move || {
        let lifecycle = app.state::<DesktopLifecycle>();
        lifecycle
            .start_update_check(UpdateCheckTrigger::Manual)
            .map_err(update_start_error)?;
        let state = lifecycle.update_lifecycle();
        Ok(update_projection(Some(&state)))
    })
    .await
    .map_err(|_| UiError::internal("Update.JoinFailed", "更新检查后台任务异常"))?
}

#[tauri::command]
pub async fn open_github_releases(app: AppHandle) -> UiResult<OpenReleaseProjection> {
    tauri::async_runtime::spawn_blocking(move || {
        let lifecycle = app.state::<DesktopLifecycle>();
        let repository = lifecycle.update_repository().ok_or_else(|| {
            UiError::from(OperationError::new(
                "Update.SourceUnavailable",
                ErrorCategory::Unavailable,
                "当前构建未包含 GitHub 发布源",
                false,
            ))
        })?;
        let projection = release_projection(&repository, &lifecycle.update_lifecycle())?;
        open_system_url(&projection.release_url)?;
        Ok(projection)
    })
    .await
    .map_err(|_| UiError::internal("Update.OpenJoinFailed", "打开发布页面后台任务异常"))?
}

#[tauri::command]
pub async fn set_permission_mode(mode: String, app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        let lifecycle = app.state::<DesktopLifecycle>();
        let requested = parse_permission(&mode)?;
        if requested != PermissionMode::Elevated {
            reset_admin_consent();
        }
        let privilege_active =
            matches!(lifecycle.privilege().state(), PrivilegeState::Active { .. });
        if requested == PermissionMode::Elevated
            && !privilege_active
            && !consume_confirmed_admin_consent()
        {
            return Err(UiError::from("管理员确认尚未完成"));
        }
        let (store, mut data) = load_app_data(&app)?;
        data.settings.permission_mode = requested.into();
        // DesiredStateOwner is the single live permission owner. The settings
        // file is only its restart seed. A downgrade closes the privileged
        // execution surface before persistence, and neither result can skip
        // observing the other.
        let (downgrade, persistence) = apply_permission_transition(
            requested,
            || lifecycle.set_desired_permission(requested),
            || lifecycle.reconcile_permission_downgrade(),
            || store.save(&data),
        );
        if persistence.is_err() {
            lifecycle.publish_settings_fault(OperationError::new(
                "Settings.PermissionPersistenceFailed",
                ErrorCategory::Unavailable,
                "权限期望已生效，但无法持久化为下次启动设置",
                true,
            ));
        }
        downgrade.map_err(|fault| {
            UiError::from(OperationError::new(
                format!("Authority.{fault:?}"),
                ErrorCategory::Authorization,
                "管理员执行面未能完全关闭",
                true,
            ))
        })?;
        persistence.map_err(|_| UiError::from("无法保存权限设置"))?;
        refresh_settings_snapshot(&app, &lifecycle)?;
        reconcile_explicit_permission(&lifecycle)?;
        Ok(())
    })
    .await
    .map_err(|_| UiError::internal("Ui.PermissionJoinFailed", "权限设置后台任务异常"))?
    .map_err(UiError::from_string)
}

fn apply_permission_transition<E>(
    requested: PermissionMode,
    set_desired: impl FnOnce(),
    secure_downgrade: impl FnOnce() -> Result<(), PrivilegeFault>,
    persist: impl FnOnce() -> Result<(), E>,
) -> (Result<(), PrivilegeFault>, Result<(), E>) {
    set_desired();
    let downgrade = if requested == PermissionMode::Elevated {
        Ok(())
    } else {
        secure_downgrade()
    };
    let persistence = persist();
    (downgrade, persistence)
}

#[tauri::command]
pub async fn begin_admin_consent(challenge_id: String) -> UiResult<AdminConsentChallenge> {
    tauri::async_runtime::spawn_blocking(move || begin_admin_consent_challenge(&challenge_id))
        .await
        .map_err(|_| {
            UiError::internal("Ui.AdminConsentBeginJoinFailed", "管理员确认后台任务异常")
        })?
}

#[tauri::command]
pub async fn cancel_admin_consent(challenge_id: String) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || cancel_admin_consent_challenge(&challenge_id))
        .await
        .map_err(|_| {
            UiError::internal("Ui.AdminConsentCancelJoinFailed", "管理员确认后台任务异常")
        })?
}

#[tauri::command]
pub async fn confirm_admin_consent(challenge_id: String) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || confirm_admin_consent_challenge(&challenge_id))
        .await
        .map_err(|_| {
            UiError::internal("Ui.AdminConsentConfirmJoinFailed", "管理员确认后台任务异常")
        })?
}

fn reconcile_explicit_permission(lifecycle: &DesktopLifecycle) -> UiResult<()> {
    let executable = std::env::current_exe().map_err(|_| {
        OperationError::new(
            "Authority.ExecutableUnavailable",
            ErrorCategory::Unavailable,
            "Unable to locate the WeBridge executable",
            true,
        )
    })?;
    let broker = executable
        .parent()
        .map(|parent| parent.join("webridge-privileged-broker.exe"))
        .ok_or_else(|| {
            OperationError::new(
                "Authority.BrokerUnavailable",
                ErrorCategory::Unavailable,
                "Unable to locate the administrator service",
                true,
            )
        })?;
    lifecycle
        .reconcile_permission_from_explicit_action(&broker)
        .map_err(|fault| {
            OperationError::new(
                format!("Authority.{fault:?}"),
                ErrorCategory::Authorization,
                "Administrator authorization did not complete",
                true,
            )
            .into()
        })
}

#[tauri::command]
pub async fn set_auto_start(enabled: bool, app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        let (store, mut data) = load_app_data(&app)?;
        let previous = data.settings.auto_start_services;
        if previous == enabled {
            return Ok(());
        }
        let manager = AutostartManager::for_current_executable()
            .map_err(|_| "无法读取开机启动设置".to_string())?;
        manager
            .set_enabled(enabled)
            .map_err(|_| "无法更新开机启动设置".to_string())?;
        data.settings.auto_start_services = enabled;
        if store.save(&data).is_err() {
            let _ = manager.set_enabled(previous);
            return Err(UiError::from("无法保存开机启动设置"));
        }
        refresh_settings_snapshot(&app, &app.state::<DesktopLifecycle>())?;
        Ok(())
    })
    .await
    .map_err(|_| UiError::internal("Ui.AutostartJoinFailed", "开机启动后台任务异常"))?
    .map_err(UiError::from_string)
}

#[tauri::command]
pub async fn set_close_window_continue_running(enabled: bool, app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        let lifecycle = app.state::<DesktopLifecycle>();
        let (store, mut data) = load_app_data(&app)?;
        data.settings.close_window_continue_running = enabled;
        store
            .save(&data)
            .map_err(|_| "无法保存常规设置".to_string())?;
        lifecycle.set_close_window_continue_running(enabled);
        refresh_settings_snapshot(&app, &lifecycle)?;
        Ok(())
    })
    .await
    .map_err(|_| UiError::internal("Ui.SettingsJoinFailed", "常规设置后台任务异常"))?
    .map_err(UiError::from_string)
}

#[tauri::command]
pub async fn save_runtime_key(value: String, app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        let secret =
            SecretString::new(value).map_err(|_| "Runtime API Key 格式无效".to_string())?;
        let credentials = WindowsCredentialStore::default();
        let unchanged = credentials
            .read_runtime_api_key()
            .map_err(|_| "无法读取 Runtime API Key 状态".to_string())?
            .as_ref()
            .is_some_and(|current| current.expose_secret() == secret.expose_secret());
        if unchanged {
            return Ok(());
        }
        credentials
            .save_runtime_api_key(&secret)
            .map_err(|_| "无法安全保存 Runtime API Key".to_string())?;
        let lifecycle = app.state::<DesktopLifecycle>();
        lifecycle.mark_connection_credentials_changed();
        refresh_settings_snapshot(&app, &lifecycle)?;
        reconnect_after_connection_change(&app, &lifecycle)?;
        Ok(())
    })
    .await
    .map_err(|_| {
        UiError::internal(
            "Ui.RuntimeKeySaveJoinFailed",
            "Runtime API Key 保存后台任务异常",
        )
    })?
    .map_err(UiError::from_string)
}

#[tauri::command]
pub async fn delete_runtime_key(app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        let deleted = WindowsCredentialStore::default()
            .delete_runtime_api_key()
            .map_err(|_| "无法删除Runtime API Key".to_string())?;
        if deleted {
            let lifecycle = app.state::<DesktopLifecycle>();
            lifecycle.mark_connection_credentials_changed();
            refresh_settings_snapshot(&app, &lifecycle)?;
            reconnect_after_connection_change(&app, &lifecycle)?;
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        UiError::internal(
            "Ui.RuntimeKeyDeleteJoinFailed",
            "Runtime API Key 删除后台任务异常",
        )
    })?
    .map_err(UiError::from_string)
}

#[tauri::command]
pub async fn retry_connection(app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        let lifecycle = app.state::<DesktopLifecycle>();
        lifecycle
            .manual_retry_after_attention()
            .map_err(|_| "当前连接无法重试".to_string())?;
        Ok(())
    })
    .await
    .map_err(|_| UiError::internal("Ui.ConnectionRetryJoinFailed", "连接重试后台任务异常"))?
    .map_err(UiError::from_string)
}

#[tauri::command]
pub async fn add_project(
    path: String,
    defer_activation: Option<bool>,
    app: AppHandle,
) -> UiResult<String> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<String> {
        let lifecycle = app.state::<DesktopLifecycle>();
        add_project_blocking(path, defer_activation, &app, &lifecycle)
    })
    .await
    .map_err(|_| UiError::internal("Ui.ProjectAddJoinFailed", "项目添加后台任务异常"))?
    .map_err(UiError::from_string)
}

pub(crate) fn add_project_blocking(
    path: String,
    defer_activation: Option<bool>,
    app: &AppHandle,
    lifecycle: &DesktopLifecycle,
) -> UiResult<String> {
    let candidate_path = PathBuf::from(path);
    let validated = WorkspaceValidator
        .validate(&candidate_path)
        .map_err(|_| "所选项目无法验证".to_string())?;
    let (store, mut data) = load_app_data(app)?;
    let generated = WorkspaceId::from_validated(new_workspace_id())
        .map_err(|_| "无法创建项目记录".to_string())?;
    let id = data
        .workspace
        .registry
        .upsert_validated(
            generated,
            validated.execution_path(),
            &validated,
            unix_seconds(),
        )
        .map_err(|_| "无法保存项目记录".to_string())?;
    let id_value = id.as_str().to_owned();
    if defer_activation.unwrap_or(false) {
        store
            .save(&data)
            .map_err(|_| "无法保存项目记录".to_string())?;
        refresh_settings_snapshot(app, lifecycle)?;
        return Ok(id_value);
    }
    activate_project(
        app,
        lifecycle,
        &store,
        &mut data,
        id,
        validated.execution_path(),
    )?;
    refresh_settings_snapshot(app, lifecycle)?;
    Ok(id_value)
}

#[tauri::command]
pub async fn select_project(id: String, app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        let lifecycle = app.state::<DesktopLifecycle>();
        select_project_blocking(id, &app, &lifecycle)
    })
    .await
    .map_err(|_| UiError::internal("Ui.ProjectSelectJoinFailed", "项目切换后台任务异常"))?
    .map_err(UiError::from_string)
}

pub(crate) fn select_project_blocking(
    id: String,
    app: &AppHandle,
    lifecycle: &DesktopLifecycle,
) -> UiResult<()> {
    let id = WorkspaceId::from_validated(id).map_err(|_| "项目不存在".to_string())?;
    let (store, mut data) = load_app_data(app)?;
    let entry = data
        .workspace
        .registry
        .get(&id)
        .cloned()
        .ok_or_else(|| "项目不存在".to_string())?;
    let validated = WorkspaceValidator
        .validate(&entry.display_path)
        .map_err(|_| "项目已无法访问".to_string())?;
    if entry.validated_identity.as_str() != validated.identity().as_str() {
        return Err(UiError::from("项目身份已变化，请重新添加"));
    }
    activate_project(
        app,
        lifecycle,
        &store,
        &mut data,
        id,
        validated.execution_path(),
    )?;
    refresh_settings_snapshot(app, lifecycle)
}

#[tauri::command]
pub async fn remove_project(id: String, app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        let lifecycle = app.state::<DesktopLifecycle>();
        remove_project_blocking(id, &app, &lifecycle)
    })
    .await
    .map_err(|_| UiError::internal("Ui.ProjectRemoveJoinFailed", "项目移除后台任务异常"))?
    .map_err(UiError::from_string)
}

fn remove_project_blocking(
    id: String,
    app: &AppHandle,
    lifecycle: &DesktopLifecycle,
) -> UiResult<()> {
    let id = WorkspaceId::from_validated(id).map_err(|_| "项目不存在".to_string())?;
    let (store, mut data) = load_app_data(app)?;
    if data.workspace.registry.get(&id).is_none() {
        return Err(UiError::from("项目不存在"));
    }
    let was_active = data.workspace.active_workspace_id.as_ref() == Some(&id);
    if was_active {
        data.workspace.clear_active();
    }
    let _ = data.workspace.registry.remove(&id);
    store
        .save(&data)
        .map_err(|_| "无法保存项目变更".to_string())?;
    if was_active {
        lifecycle.set_desired_workspace(None);
        lifecycle.set_desired_services(ServiceIntent::Disabled);
        lifecycle
            .stop_runtime_for_control_plane()
            .map_err(|_| "项目移除目标已保存，但旧服务尚未完全停止".to_string())?;
    }
    refresh_settings_snapshot(app, lifecycle)?;
    Ok(())
}

fn activate_project(
    app: &AppHandle,
    lifecycle: &DesktopLifecycle,
    store: &SettingsStore,
    data: &mut AppData,
    id: WorkspaceId,
    candidate: &Path,
) -> UiResult<()> {
    clear_manual_stop_for_explicit_action(app)?;
    data.workspace
        .set_active_reference(id.clone())
        .map_err(|_| "无法设置当前项目".to_string())?;
    store
        .save(data)
        .map_err(|_| "无法保存当前项目".to_string())?;
    lifecycle.set_desired_workspace(Some(DesiredWorkspace::new(id, candidate)));
    lifecycle.set_desired_services(ServiceIntent::Enabled);
    lifecycle
        .reconcile_runtime_from_desired_state(|| production_runtime_config_for_path(candidate))
        .map_err(|error| runtime_reconciliation_message(error, "项目目标已保存"))
}

fn production_runtime_config_for_path(path: &Path) -> UiResult<ProductionRuntimeConfig> {
    Ok(ProductionRuntimeConfig::new(production_install_root()?, path))
}

fn production_runtime_config_for_active_workspace(
    data: &AppData,
) -> UiResult<ProductionRuntimeConfig> {
    let entry = data
        .workspace
        .active_entry()
        .ok_or_else(|| "尚未选择项目".to_string())?;
    let validated = WorkspaceValidator
        .validate(&entry.display_path)
        .map_err(|_| "当前项目已无法访问".to_string())?;
    if entry.validated_identity.as_str() != validated.identity().as_str() {
        return Err(UiError::from("项目身份已变化，请重新添加"));
    }
    production_runtime_config_for_path(validated.execution_path())
}

fn reconnect_after_connection_change(
    app: &AppHandle,
    lifecycle: &DesktopLifecycle,
) -> UiResult<()> {
    lifecycle
        .reconcile_runtime_from_desired_state(|| {
            let (_, data) = load_app_data(app)?;
            production_runtime_config_for_active_workspace(&data)
        })
        .map_err(|error| runtime_reconciliation_message(error, "连接设置已保存"))
}

fn runtime_reconciliation_message(
    error: DesktopRuntimeReconcileError<UiError>,
    context: &str,
) -> UiError {
    match error {
        DesktopRuntimeReconcileError::Configuration(error) => error,
        DesktopRuntimeReconcileError::Start(error) => OperationError::new(
            "Runtime.ReconcileStartFailed",
            ErrorCategory::Unavailable,
            format!("{context}，{}", runtime_start_message(error)),
            true,
        )
        .into(),
        DesktopRuntimeReconcileError::Control(_) => OperationError::new(
            "Runtime.ReconcileControlFailed",
            ErrorCategory::Unavailable,
            format!("{context}，运行服务仍在收敛"),
            true,
        )
        .into(),
        DesktopRuntimeReconcileError::WaitingForObservation => OperationError::new(
            "Runtime.Reconciling",
            ErrorCategory::Conflict,
            format!("{context}，运行服务正在收敛"),
            true,
        )
        .into(),
    }
}

#[tauri::command]
pub async fn restart_services(app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        clear_manual_stop_for_explicit_action(&app)?;
        let lifecycle = app.state::<DesktopLifecycle>();
        lifecycle.set_desired_services(ServiceIntent::Enabled);
        let (_, data) = load_app_data(&app)?;
        let config = production_runtime_config_for_active_workspace(&data)?;
        Ok(lifecycle
            .backend_handle()
            .restart_production_runtime(config)
            .map_err(|_| "无法重启服务".to_string())?)
    })
    .await
    .map_err(|_| UiError::internal("Ui.ServicesRestartJoinFailed", "服务重启后台任务异常"))?
    .map_err(UiError::from_string)
}

#[tauri::command]
pub async fn stop_services(app: AppHandle) -> UiResult<()> {
    tauri::async_runtime::spawn_blocking(move || -> UiResult<()> {
        let app_data = app_data_dir(&app)?;
        let lifecycle = app.state::<DesktopLifecycle>();
        let report =
            manual_stop_services(&app_data, &lifecycle).map_err(|_| "无法关闭服务".to_string())?;
        if report.privilege_stop_failed
            || report.lower_runtime_stop_failed
        {
            return Err(UiError::from("服务关闭不完整，请查看诊断"));
        }
        Ok(())
    })
    .await
    .map_err(|_| UiError::internal("Ui.ServicesStopJoinFailed", "服务关闭后台任务异常"))?
    .map_err(UiError::from_string)
}

fn runtime_start_message(error: DesktopRuntimeStartError) -> String {
    match error {
        DesktopRuntimeStartError::AlreadyRegistered => {
            "本地编码服务已在运行，请重试项目激活".to_string()
        }
        DesktopRuntimeStartError::Runtime(error) => runtime_fault_message(&error.fault).to_string(),
    }
}

fn runtime_fault_message(fault: &RuntimeFault) -> &'static str {
    match fault {
        RuntimeFault::WorkspaceMissing | RuntimeFault::WorkspaceInvalid => {
            "项目目录不可用，请返回项目与权限页面重新选择"
        }
        RuntimeFault::RuntimeMissing | RuntimeFault::RuntimeChecksumMismatch => {
            "本地运行环境缺失或损坏，请重新安装 WeBridge"
        }
        RuntimeFault::ProcessOwnershipFailed => {
            "本地服务进程无法安全启动，请重启 WeBridge 后重试"
        }
        RuntimeFault::McpSpawnFailed | RuntimeFault::McpHealthTimeout | RuntimeFault::McpExited => {
            "编码服务启动失败，请重试"
        }
        RuntimeFault::PolicyBindFailed
        | RuntimeFault::PolicyInvalid
        | RuntimeFault::PolicyCapabilityUnknown => "本地安全策略服务启动失败，请重试",
        RuntimeFault::RuntimeKeyMissing => "Runtime API Key未配置，请返回 OpenAI 页面重新保存",
        RuntimeFault::SecretStoreFailed => "无法读取 Windows 安全凭据中的Runtime API Key",
        RuntimeFault::PortUnavailable => "本地服务端口暂时不可用，请关闭冲突程序后重试",
        RuntimeFault::UserStopped => "本地服务已停止，请重试",
        RuntimeFault::SecretInjectionUnsupported | RuntimeFault::ConfigurationInvalid => "本地服务配置无效，请重试",
        RuntimeFault::Unknown => "本地服务启动失败，请重试",
    }
}

fn clear_manual_stop_for_explicit_action(app: &AppHandle) -> UiResult<()> {
    let app_data = app_data_dir(app)?;
    let store = StartupProfileStore::new(app_data.join(STARTUP_PROFILE_FILE_NAME));
    let mut profile = store.load().map_err(|_| "无法读取连接设置".to_string())?;
    if profile.manual_stop_latched() {
        profile.clear_manual_stop();
        store
            .save(&profile)
            .map_err(|_| "无法保存连接设置".to_string())?;
    }
    Ok(())
}

fn load_app_data(app: &AppHandle) -> UiResult<(SettingsStore, AppData)> {
    let store = SettingsStore::new(app_data_dir(app)?.join("settings.json"));
    let data = store.load().map_err(|_| "无法读取设置".to_string())?;
    Ok((store, data))
}

pub(crate) fn refresh_settings_snapshot(
    app: &AppHandle,
    lifecycle: &DesktopLifecycle,
) -> UiResult<()> {
    let (_, data) = load_app_data(app)?;
    let (runtime_key_saved, runtime_key_length, error) =
        match WindowsCredentialStore::default().read_runtime_api_key() {
            Ok(secret) => (
                secret.is_some(),
                secret
                    .as_ref()
                    .map(|secret| secret.expose_secret().chars().count()),
                None,
            ),
            Err(_) => (
                false,
                None,
                Some(crate::domain::OperationError::new(
                    "Settings.CredentialMetadataUnavailable",
                    crate::domain::ErrorCategory::Unavailable,
                    "Runtime credential metadata is unavailable",
                    true,
                )),
            ),
        };
    lifecycle.publish_settings_snapshot(
        crate::control_plane::snapshot::SettingsProjection::from_app_data(
            &data,
            runtime_key_saved,
            runtime_key_length,
        ),
        error,
    );
    Ok(())
}

fn app_data_dir(app: &AppHandle) -> UiResult<PathBuf> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|_| "无法定位应用数据目录".to_string())?)
}

fn production_install_root() -> UiResult<PathBuf> {
    #[cfg(debug_assertions)]
    {
        Ok(PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| "无法定位本地运行环境".to_string())?)
    }
    #[cfg(not(debug_assertions))]
    {
        std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .ok_or_else(|| "无法定位本地运行环境".to_string())
            .map_err(UiError::from_string)
    }
}

fn new_workspace_id() -> String {
    format!("ui-{}-{}", std::process::id(), unix_nanos())
}
fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn parse_permission(value: &str) -> UiResult<PermissionMode> {
    match value {
        "edit" => Ok(PermissionMode::Edit),
        "full" => Ok(PermissionMode::Full),
        "admin" => Ok(PermissionMode::Elevated),
        _ => Err(UiError::from("权限模式无效")),
    }
}
fn open_system_url(url: &str) -> UiResult<()> {
    let operation = wide("open");
    let target = wide(url);
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if result as isize <= 32 {
        return Err(UiError::from(OperationError::new(
            "Update.OpenFailed",
            ErrorCategory::Unavailable,
            "无法使用系统浏览器打开发布页面",
            true,
        )));
    }
    Ok(())
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn permission_downgrade_closes_privileged_surface_before_failed_persistence() {
        let events = RefCell::new(Vec::new());
        let (downgrade, persistence) = apply_permission_transition(
            PermissionMode::Full,
            || events.borrow_mut().push("desired"),
            || {
                events.borrow_mut().push("broker_disabled");
                Ok(())
            },
            || {
                events.borrow_mut().push("persistence_attempted");
                Err("disk_full")
            },
        );
        assert_eq!(downgrade, Ok(()));
        assert_eq!(persistence, Err("disk_full"));
        assert_eq!(
            events.into_inner(),
            ["desired", "broker_disabled", "persistence_attempted"]
        );
    }
    #[test]
    fn runtime_start_fault_messages_are_redacted_and_actionable() {
        assert_eq!(
            runtime_fault_message(&RuntimeFault::RuntimeKeyMissing),
            "Runtime API Key未配置，请返回 OpenAI 页面重新保存"
        );
        assert_eq!(
            runtime_fault_message(&RuntimeFault::ConfigurationInvalid),
            "本地服务配置无效，请重试"
        );
        for fault in [
            RuntimeFault::RuntimeChecksumMismatch,
            RuntimeFault::McpSpawnFailed,
            RuntimeFault::McpHealthTimeout,
            RuntimeFault::PolicyInvalid,
        ] {
            let message = runtime_fault_message(&fault);
            assert!(!message.contains("RuntimeFault"));
            assert!(!message.contains("OrchestratorError"));
            assert!(!message.contains("synthetic-secret"));
        }
    }
}
