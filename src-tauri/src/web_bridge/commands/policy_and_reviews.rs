use std::{sync::Arc, thread};
use tauri::AppHandle;

use crate::credentials::SecretString;
use super::super::{
    config_and_state::{
        BridgeChannel, CommandDetails, WebBridgeState, config_file_path, load_saved_config,
        notify_ui, push_log, write_saved_config,
    },
    gateway::{self, PermissionLevel, PresetCommand, validate_presets},
    oauth::{self, StaticClientCredentials},
};

pub(super) fn set_permission_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    permission_level: PermissionLevel,
    channel: Option<BridgeChannel>,
) -> Result<String, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let channel = channel.unwrap_or_default();
    let slot = channels.get(channel);
    let mut gateway = slot
        .active()
        .map(|r| r.gateway.lock())
        .transpose()
        .map_err(|_| "无法读取网关状态")?;
    let cfg_path = config_file_path(app)?;
    let mut saved = load_saved_config(&cfg_path);
    match channel {
        BridgeChannel::Web => saved.permission_level = permission_level,
        BridgeChannel::Local => saved.local_permission_level = Some(permission_level),
        BridgeChannel::DeepSeek => saved.deepseek_permission_level = Some(permission_level),
    }
    saved.normalize_shell_approval();
    write_saved_config(&cfg_path, &saved)?;
    if let Some(gateway) = &mut gateway {
        gateway.set_permission(permission_level);
    }
    let label = match permission_level {
        PermissionLevel::Approval => "审批模式（读写均需确认）",
        PermissionLevel::AutoRead => "自动读 · 写审批",
        PermissionLevel::DirectReadWrite => "直接读写（含一键撤销）",
    };
    push_log(&slot.logs, &format!("已切换权限模式: {label}"));
    notify_ui(Some(app), false);
    Ok(format!("已切换为{label}"))
}

pub(super) fn set_shell_enabled_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    enabled: bool,
    channel: Option<BridgeChannel>,
) -> Result<String, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let channel = channel.unwrap_or_default();
    let slot = channels.get(channel);
    let mut gateway = slot
        .active()
        .map(|r| r.gateway.lock())
        .transpose()
        .map_err(|_| "无法读取网关状态")?;
    let cfg_path = config_file_path(app)?;
    let mut saved = load_saved_config(&cfg_path);
    match channel {
        BridgeChannel::Web => saved.shell_enabled = enabled,
        BridgeChannel::Local => saved.local_shell_enabled = Some(enabled),
        BridgeChannel::DeepSeek => saved.deepseek_shell_enabled = Some(enabled),
    }
    saved.normalize_shell_approval();
    write_saved_config(&cfg_path, &saved)?;
    if let Some(gateway) = &mut gateway {
        gateway.set_shell_enabled(enabled);
    }
    let msg = if enabled {
        format!("已开启 {} 命令行", channel.label())
    } else {
        format!("已关闭 {} 命令行", channel.label())
    };
    push_log(&slot.logs, &msg);
    notify_ui(Some(app), false);
    Ok(msg)
}

pub(super) fn set_shell_auto_approve_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    enabled: bool,
    channel: Option<BridgeChannel>,
) -> Result<String, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let channel = channel.unwrap_or_default();
    let slot = channels.get(channel);
    let mut gateway = slot
        .active()
        .map(|r| r.gateway.lock())
        .transpose()
        .map_err(|_| "无法读取网关状态")?;
    let cfg_path = config_file_path(app)?;
    let mut saved = load_saved_config(&cfg_path);
    let (shell_enabled, effective_enabled) = match channel {
        BridgeChannel::Web => {
            let eff = enabled
                && saved.shell_enabled
                && saved.permission_level == PermissionLevel::DirectReadWrite;
            saved.shell_auto_approve = eff;
            (saved.shell_enabled, eff)
        }
        BridgeChannel::Local => {
            let shell_on = saved.local_shell_enabled.unwrap_or(saved.shell_enabled);
            let perm = saved.local_permission_level.unwrap_or(saved.permission_level);
            let eff = enabled && shell_on && perm == PermissionLevel::DirectReadWrite;
            saved.local_shell_auto_approve = Some(eff);
            (shell_on, eff)
        }
        BridgeChannel::DeepSeek => {
            let shell_on = saved.deepseek_shell_enabled.unwrap_or(saved.shell_enabled);
            let perm = saved.deepseek_permission_level.unwrap_or(saved.permission_level);
            let eff = enabled && shell_on && perm == PermissionLevel::DirectReadWrite;
            saved.deepseek_shell_auto_approve = Some(eff);
            (shell_on, eff)
        }
    };
    write_saved_config(&cfg_path, &saved)?;
    if let Some(gateway) = &mut gateway {
        gateway.set_shell_auto_approve(effective_enabled);
    }
    let msg = if !enabled {
        format!("已关闭 {} 命令行免审批", channel.label())
    } else if !shell_enabled {
        format!("{} 命令行已关闭，无法启用免审批", channel.label())
    } else if effective_enabled {
        format!("已开启 {} 命令行直接执行（免审批）", channel.label())
    } else {
        format!(
            "{} 仅在“直接读写”权限下免审批，当前保持需审批",
            channel.label()
        )
    };
    push_log(&slot.logs, &msg);
    notify_ui(Some(app), false);
    Ok(msg)
}

pub(super) fn set_auto_start_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    enabled: bool,
    channel: Option<BridgeChannel>,
) -> Result<String, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let cfg_path = config_file_path(app)?;
    let mut saved = load_saved_config(&cfg_path);
    let channel = channel.unwrap_or_default();
    match channel {
        BridgeChannel::Web => saved.auto_start = enabled,
        BridgeChannel::Local => saved.local_auto_start = Some(enabled),
        BridgeChannel::DeepSeek => saved.deepseek_auto_start = Some(enabled),
    }
    write_saved_config(&cfg_path, &saved)?;
    let message = format!(
        "已{} {} 应用启动时自动运行",
        if enabled { "开启" } else { "关闭" },
        channel.label()
    );
    push_log(&channels.get(channel).logs, &message);
    notify_ui(Some(app), false);
    Ok(message)
}

pub(super) fn set_presets_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    presets: Vec<PresetCommand>,
) -> Result<String, String> {
    let cleaned = validate_presets(presets)?;
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let cfg_path = config_file_path(app)?;
    let mut saved = load_saved_config(&cfg_path);
    saved.presets = cleaned.clone();
    write_saved_config(&cfg_path, &saved)?;
    let count = cleaned.len();
    for slot in [&channels.web, &channels.local] {
        if let Some(r) = slot.active() {
            r.gateway
                .lock()
                .map_err(|_| "无法读取网关状态")?
                .set_presets(cleaned.clone());
            push_log(&slot.logs, &format!("已更新白名单预设命令（共 {count} 条）"));
        }
    }
    notify_ui(Some(app), false);
    Ok(format!("已保存 {count} 条白名单预设命令"))
}

pub(super) fn review_all_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    approve: bool,
    channel: Option<BridgeChannel>,
) -> Result<String, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let slot = channels.get(channel.unwrap_or_default());
    let r = slot.require_active()?;

    let count = {
        let mut gateway = r.gateway.lock().map_err(|_| "无法读取审批状态")?;
        gateway.review_all(approve)
    };
    let msg = if approve {
        format!("已批量批准并处理 {count} 个文件请求")
    } else {
        format!("已批量拒绝 {count} 个文件请求")
    };
    push_log(&slot.logs, &msg);
    notify_ui(Some(app), false);
    Ok(msg)
}

pub(super) fn revert_change_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    id: String,
    channel: Option<BridgeChannel>,
) -> Result<String, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let slot = channels.get(channel.unwrap_or_default());
    let r = slot.require_active()?;

    let msg = {
        let mut gateway = r.gateway.lock().map_err(|_| "无法读取变更历史")?;
        gateway.revert_change(&id)?
    };
    push_log(&slot.logs, &msg);
    notify_ui(Some(app), false);
    Ok(msg)
}

pub(super) fn review_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    id: String,
    approve: bool,
    channel: Option<BridgeChannel>,
) -> Result<String, String> {
    let channel = channel.unwrap_or_default();
    let (outcome, gateway_arc, stop_arc, logs_arc) = {
        let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
        let slot = channels.get(channel);
        let r = slot.require_active()?;
        let outcome = {
            let mut gateway = r.gateway.lock().map_err(|_| "无法读取审批状态")?;
            gateway.review_ticket(&id, approve)?
        };
        (
            outcome,
            Arc::clone(&r.gateway),
            Arc::clone(&r.stop),
            Arc::clone(&slot.logs),
        )
    };
    let reply = match outcome {
        gateway::ReviewOutcome::Immediate(msg) => {
            push_log(
                &logs_arc,
                &format!("审批请求 {id}: {}", if approve { msg } else { "已拒绝" }),
            );
            msg.to_owned()
        }
        gateway::ReviewOutcome::RunShell(job) => {
            let summary = gateway::shell_log_summary(&job.shell.command);
            push_log(&logs_arc, &format!("已批准执行 PowerShell: {summary}"));
            let app_handle = app.clone();
            let thread_logs = Arc::clone(&logs_arc);
            let thread_gateway = Arc::clone(&gateway_arc);
            if thread::Builder::new()
                .name("gemini-shell-review".into())
                .spawn(move || {
                    let on_command = |msg: &str, _details: CommandDetails| {
                        push_log(&thread_logs, msg);
                    };
                    gateway::run_approved_shell(&thread_gateway, job, &stop_arc, &on_command);
                    notify_ui(Some(&app_handle), false);
                })
                .is_err()
            {
                if let Ok(mut gw) = gateway_arc.lock() {
                    gw.fail_running_shell_ticket(&id, "无法创建命令执行线程");
                }
                notify_ui(Some(app), false);
                return Err("无法启动命令执行线程".into());
            }
            "已批准，正在后台执行命令".to_owned()
        }
    };
    notify_ui(Some(app), false);
    Ok(reply)
}

pub(super) fn oauth_decide_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    req_id: String,
    approve: bool,
) -> Result<String, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let slot = &channels.web;
    let r = slot.require_active()?;
    let (auth, _) = r.web_endpoint().ok_or("网页桥接未启动")?;
    let msg = auth.decide(&req_id, approve)?;
    push_log(&slot.logs, &msg);
    notify_ui(Some(app), false);
    Ok(msg)
}

pub(super) fn oauth_revoke_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    client_id: Option<String>,
) -> Result<String, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let slot = &channels.web;
    let r = slot.require_active()?;
    let (auth, _) = r.web_endpoint().ok_or("网页桥接未启动")?;
    let revoked_ids: Vec<String> = match client_id.as_ref() {
        Some(id) if !id.is_empty() => vec![id.clone()],
        _ => auth.snapshot().1.into_iter().map(|client| client.id).collect(),
    };
    let msg = match client_id {
        Some(id) if !id.is_empty() => auth.revoke_client(&id)?,
        _ => auth.revoke_all()?,
    };
    if let Ok(gateway) = r.gateway.lock() {
        for id in revoked_ids {
            gateway
                .preset_tasks
                .cancel_owner(&oauth::sha256_hex(&format!("builtin\n{id}")));
        }
    }
    push_log(&slot.logs, &msg);
    notify_ui(Some(app), false);
    Ok(msg)
}

pub(super) fn oauth_create_static_client_inner(
    app: &AppHandle,
    state: &WebBridgeState,
    name: String,
    redirect_uri: String,
) -> Result<StaticClientCredentials, String> {
    let channels = state.0.lock().map_err(|_| "无法读取服务状态")?;
    let slot = &channels.web;
    let r = slot.require_active()?;
    let (auth, _) = r.web_endpoint().ok_or("网页桥接未启动")?;
    let creds = auth.create_static_client(&name, &redirect_uri)?;
    push_log(&slot.logs, &format!("已生成静态 OAuth 客户端: {}", creds.name));
    notify_ui(Some(app), false);
    Ok(creds)
}

#[allow(dead_code)]
pub(super) fn _secret_placeholder(_: Option<SecretString>) {}
