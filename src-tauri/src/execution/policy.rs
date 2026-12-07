use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::state::{Capability, PermissionMode, TaskKind};

mod administrator;
mod contract;

pub use administrator::reviewed_elevated_program;
use administrator::reviewed_elevated_exec;

const CONTROL_PLANE_NAMES: &[&str] = &[
    "request_permissions",
    "workspace_select",
    "workspace_add",
    "workspace_remove",
    "permission_mode_change",
    "credential_reset",
    "tunnel_config_write",
    "mcp_config_write",
];
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolDescriptor {
    pub name: &'static str,
    pub capability: Capability,
    pub task_kind: TaskKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicCapabilityDeclaration {
    pub read: bool,
    pub write: bool,
    pub process_exec: bool,
    pub git: bool,
    pub network: bool,
    pub privilege: bool,
    pub control_plane: bool,
}

impl PublicCapabilityDeclaration {
    const READ: Self = Self {
        read: true,
        write: false,
        process_exec: false,
        git: false,
        network: false,
        privilege: false,
        control_plane: false,
    };
    const PROCESS: Self = Self {
        read: false,
        write: false,
        process_exec: true,
        git: false,
        network: false,
        privilege: false,
        control_plane: false,
    };
    const GIT: Self = Self {
        read: false,
        write: false,
        process_exec: false,
        git: true,
        network: false,
        privilege: false,
        control_plane: false,
    };
    const fn workflow(
        write: bool,
        process_exec: bool,
        git: bool,
        network: bool,
        privilege: bool,
    ) -> Self {
        Self {
            read: true,
            write,
            process_exec,
            git,
            network,
            privilege,
            control_plane: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicActionDescriptor {
    pub tool: &'static str,
    pub action: &'static str,
    pub descriptor: ToolDescriptor,
    pub transitive: PublicCapabilityDeclaration,
}

const PUBLIC_CORE_TOOLS: &[&str] = &[
    "workspace_context",
    "agent_workflow",
    "filesystem",
    "exec_command",
    "command_control",
    "task_control",
    "git_workflow",
    "document_workflow",
    "view_image",
];
const PUBLIC_EDIT_MAX: &[&str] = &[
    "workspace_context",
    "agent_workflow",
    "filesystem",
    "task_control",
    "git_workflow",
    "document_workflow",
    "view_image",
];

pub const PINNED_TOOLS: &[ToolDescriptor] = &[
    ToolDescriptor {
        name: "server_info",
        capability: Capability::Read,
        task_kind: TaskKind::Other,
    },
    ToolDescriptor {
        name: "check_exec_environment",
        capability: Capability::Read,
        task_kind: TaskKind::Other,
    },
    ToolDescriptor {
        name: "get_default_cwd",
        capability: Capability::Read,
        task_kind: TaskKind::Other,
    },
    ToolDescriptor {
        name: "set_default_cwd",
        capability: Capability::Write,
        task_kind: TaskKind::Other,
    },
    ToolDescriptor {
        name: "read_file",
        capability: Capability::Read,
        task_kind: TaskKind::ReadFile,
    },
    ToolDescriptor {
        name: "list_dir",
        capability: Capability::Read,
        task_kind: TaskKind::ReadFile,
    },
    ToolDescriptor {
        name: "list_files",
        capability: Capability::Read,
        task_kind: TaskKind::ReadFile,
    },
    ToolDescriptor {
        name: "search_text",
        capability: Capability::Read,
        task_kind: TaskKind::SearchCode,
    },
    ToolDescriptor {
        name: "apply_patch",
        capability: Capability::Write,
        task_kind: TaskKind::ModifyFile,
    },
    ToolDescriptor {
        name: "exec_command",
        capability: Capability::ProcessExec,
        task_kind: TaskKind::ExecuteCommand,
    },
    ToolDescriptor {
        name: "write_stdin",
        capability: Capability::ProcessExec,
        task_kind: TaskKind::ExecuteCommand,
    },
    ToolDescriptor {
        name: "kill_session",
        capability: Capability::ProcessExec,
        task_kind: TaskKind::ExecuteCommand,
    },
    ToolDescriptor {
        name: "read_output",
        capability: Capability::ProcessExec,
        task_kind: TaskKind::ExecuteCommand,
    },
    ToolDescriptor {
        name: "git_status",
        capability: Capability::Git,
        task_kind: TaskKind::GitOperation,
    },
    ToolDescriptor {
        name: "git_diff",
        capability: Capability::Git,
        task_kind: TaskKind::GitOperation,
    },
    ToolDescriptor {
        name: "git_log",
        capability: Capability::Git,
        task_kind: TaskKind::GitOperation,
    },
    ToolDescriptor {
        name: "git_show",
        capability: Capability::Git,
        task_kind: TaskKind::GitOperation,
    },
    ToolDescriptor {
        name: "git_blame",
        capability: Capability::Git,
        task_kind: TaskKind::GitOperation,
    },
    ToolDescriptor {
        name: "request_permissions",
        capability: Capability::ControlPlane,
        task_kind: TaskKind::Other,
    },
    ToolDescriptor {
        name: "view_image",
        capability: Capability::Read,
        task_kind: TaskKind::ReadFile,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyError {
    ReadFailed,
    InvalidToml,
    ContractMismatch(&'static str),
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadFailed => f.write_str("runtime policy could not be read"),
            Self::InvalidToml => f.write_str("runtime policy TOML is invalid"),
            Self::ContractMismatch(field) => write!(f, "runtime policy contract mismatch: {field}"),
        }
    }
}

impl std::error::Error for PolicyError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
    UnknownTool,
    ControlPlane,
    ToolNotAllowedInMode,
    IndirectProcessExecInEdit,
    IndirectControlPlane,
    IndirectUnknownCapability,
    NetworkRouteNotAvailable,
    PrivilegedRouteNotAvailable,
    ElevatedExecNotReviewed,
    VerbatimExecutionPath,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyDecision {
    pub descriptor: ToolDescriptor,
    pub allowed: bool,
    pub deny_reason: Option<DenyReason>,
}

#[derive(Debug, Clone)]
pub struct CapabilityPolicy {
    edit_allowed: HashSet<String>,
    full_allowed: HashSet<String>,
    elevated_allowed: HashSet<String>,
    blocked: HashSet<String>,
    public_edit_allowed: HashSet<String>,
    public_full_allowed: HashSet<String>,
    public_elevated_allowed: HashSet<String>,
}

impl CapabilityPolicy {
    pub fn load(path: &Path) -> Result<Self, PolicyError> {
        let text = fs::read_to_string(path).map_err(|_| PolicyError::ReadFailed)?;
        Self::from_toml(&text)
    }

    pub fn classify_public_action(
        &self,
        tool_name: &str,
        arguments: &Value,
    ) -> Option<PublicActionDescriptor> {
        classify_public_action(tool_name, arguments)
    }

    pub fn decide_public(
        &self,
        mode: PermissionMode,
        tool_name: &str,
        arguments: &Value,
    ) -> PolicyDecision {
        let Some(action) = classify_public_action(tool_name, arguments) else {
            return denied(
                ToolDescriptor {
                    name: "webridge-public-unknown",
                    capability: Capability::Unknown,
                    task_kind: TaskKind::Other,
                },
                DenyReason::UnknownTool,
            );
        };
        let declaration = action.transitive;
        if declaration.control_plane {
            return denied(action.descriptor, DenyReason::ControlPlane);
        }
        if declaration.privilege {
            return denied(action.descriptor, DenyReason::PrivilegedRouteNotAvailable);
        }
        if declaration.network {
            return denied(action.descriptor, DenyReason::NetworkRouteNotAvailable);
        }
        if mode == PermissionMode::Edit && declaration.process_exec {
            return denied(action.descriptor, DenyReason::IndirectProcessExecInEdit);
        }
        let allowed = match mode {
            PermissionMode::Edit => &self.public_edit_allowed,
            PermissionMode::Full => &self.public_full_allowed,
            PermissionMode::Elevated => &self.public_elevated_allowed,
        };
        if !allowed.contains(tool_name) {
            return denied(action.descriptor, DenyReason::ToolNotAllowedInMode);
        }
        PolicyDecision {
            descriptor: action.descriptor,
            allowed: true,
            deny_reason: None,
        }
    }

    pub fn public_tool_allowed_in_mode(&self, mode: PermissionMode, tool_name: &str) -> bool {
        let allowed = match mode {
            PermissionMode::Edit => &self.public_edit_allowed,
            PermissionMode::Full => &self.public_full_allowed,
            PermissionMode::Elevated => &self.public_elevated_allowed,
        };
        PUBLIC_CORE_TOOLS.contains(&tool_name) && allowed.contains(tool_name)
    }

    pub fn public_allowed_tools(&self, mode: PermissionMode) -> Vec<&'static str> {
        let allowed = match mode {
            PermissionMode::Edit => &self.public_edit_allowed,
            PermissionMode::Full => &self.public_full_allowed,
            PermissionMode::Elevated => &self.public_elevated_allowed,
        };
        PUBLIC_CORE_TOOLS
            .iter()
            .copied()
            .filter(|tool| allowed.contains(*tool))
            .collect()
    }

    pub fn classify(&self, name: &str) -> ToolDescriptor {
        if name == "elevated_exec" {
            return ToolDescriptor {
                name: "elevated_exec",
                capability: Capability::ElevatedExec,
                task_kind: TaskKind::ElevatedOperation,
            };
        }
        if is_control_plane_name(name) {
            return ToolDescriptor {
                name: "control-plane",
                capability: Capability::ControlPlane,
                task_kind: TaskKind::Other,
            };
        }
        PINNED_TOOLS
            .iter()
            .copied()
            .find(|descriptor| descriptor.name == name)
            .unwrap_or(ToolDescriptor {
                name: "unknown",
                capability: Capability::Unknown,
                task_kind: TaskKind::Other,
            })
    }

    pub fn decide(
        &self,
        mode: PermissionMode,
        tool_name: &str,
        indirect_capabilities: &[Capability],
    ) -> PolicyDecision {
        let descriptor = self.classify(tool_name);
        if descriptor.capability == Capability::Unknown {
            return denied(descriptor, DenyReason::UnknownTool);
        }
        if descriptor.capability == Capability::ControlPlane || self.blocked.contains(tool_name) {
            return denied(descriptor, DenyReason::ControlPlane);
        }
        if indirect_capabilities.contains(&Capability::ControlPlane) {
            return denied(descriptor, DenyReason::IndirectControlPlane);
        }
        if indirect_capabilities.contains(&Capability::Unknown) {
            return denied(descriptor, DenyReason::IndirectUnknownCapability);
        }
        if indirect_capabilities.iter().any(|cap| {
            matches!(
                cap,
                Capability::ElevatedExec | Capability::PrivilegedExternalRuntime
            )
        }) {
            return denied(descriptor, DenyReason::PrivilegedRouteNotAvailable);
        }
        if mode == PermissionMode::Edit && indirect_capabilities.contains(&Capability::ProcessExec)
        {
            return denied(descriptor, DenyReason::IndirectProcessExecInEdit);
        }
        let allowed = match mode {
            PermissionMode::Edit => &self.edit_allowed,
            PermissionMode::Full => &self.full_allowed,
            PermissionMode::Elevated => &self.elevated_allowed,
        };
        if !allowed.contains(tool_name) {
            return denied(descriptor, DenyReason::ToolNotAllowedInMode);
        }
        PolicyDecision {
            descriptor,
            allowed: true,
            deny_reason: None,
        }
    }

    pub fn decide_request(
        &self,
        mode: PermissionMode,
        tool_name: &str,
        indirect_capabilities: &[Capability],
        arguments: &Value,
    ) -> PolicyDecision {
        if tool_name == "elevated_exec" && mode != PermissionMode::Elevated {
            return denied(
                self.classify(tool_name),
                DenyReason::PrivilegedRouteNotAvailable,
            );
        }
        let decision = self.decide(mode, tool_name, indirect_capabilities);
        if !decision.allowed || decision.descriptor.capability != Capability::ElevatedExec {
            return decision;
        }
        if !reviewed_elevated_exec(arguments) {
            return denied(decision.descriptor, DenyReason::ElevatedExecNotReviewed);
        }
        decision
    }

    pub fn tool_allowed_for_list(&self, mode: PermissionMode, tool_name: &str) -> bool {
        self.decide(mode, tool_name, &[]).allowed
    }

    pub fn privileged_tool_visible(&self, _mode: PermissionMode, tool_name: &str) -> bool {
        tool_name == "elevated_exec"
            && self.elevated_allowed.contains(tool_name)
            && self.classify(tool_name).capability == Capability::ElevatedExec
    }
}

fn denied(descriptor: ToolDescriptor, reason: DenyReason) -> PolicyDecision {
    PolicyDecision {
        descriptor,
        allowed: false,
        deny_reason: Some(reason),
    }
}

fn public_descriptor(
    tool: &'static str,
    action: &'static str,
    capability: Capability,
    task_kind: TaskKind,
    transitive: PublicCapabilityDeclaration,
) -> PublicActionDescriptor {
    PublicActionDescriptor {
        tool,
        action,
        descriptor: ToolDescriptor {
            name: tool,
            capability,
            task_kind,
        },
        transitive,
    }
}

fn classify_public_action(tool_name: &str, arguments: &Value) -> Option<PublicActionDescriptor> {
    let action = arguments.get("action").and_then(Value::as_str);
    let dry_run = arguments
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match tool_name {
        "workspace_context" if action.is_none() => Some(public_descriptor(
            "workspace_context",
            "context",
            Capability::Read,
            TaskKind::ReadFile,
            PublicCapabilityDeclaration::READ,
        )),
        "filesystem" => {
            let filesystem_action: &'static str = match action? {
                "list" => "list",
                "stat" => "stat",
                "read" => "read",
                "write" => "write",
                "replace" => "replace",
                "patch" => "patch",
                "search" => "search",
                "search_content" => "search_content",
                "copy" => "copy",
                "move" => "move",
                "delete" => "delete",
                "hash" => "hash",
                _ => return None,
            };
            let (capability, task_kind, declaration) = match filesystem_action {
                "search" | "search_content" => (
                    Capability::Read,
                    TaskKind::SearchCode,
                    PublicCapabilityDeclaration::READ,
                ),
                "list" | "stat" | "read" | "hash" => (
                    Capability::Read,
                    TaskKind::ReadFile,
                    PublicCapabilityDeclaration::READ,
                ),
                _ => (
                    Capability::Write,
                    TaskKind::ModifyFile,
                    PublicCapabilityDeclaration::workflow(true, false, false, false, false),
                ),
            };
            Some(public_descriptor(
                "filesystem",
                filesystem_action,
                capability,
                task_kind,
                declaration,
            ))
        }
        "exec_command" if action.is_none() => Some(public_descriptor(
            "exec_command",
            if dry_run { "explain" } else { "execute" },
            Capability::ProcessExec,
            if dry_run {
                TaskKind::Other
            } else {
                TaskKind::ExecuteCommand
            },
            if dry_run {
                PublicCapabilityDeclaration::READ
            } else {
                PublicCapabilityDeclaration::PROCESS
            },
        )),
        "command_control" => match action? {
            "adopt" => Some(public_descriptor(
                "command_control",
                "adopt",
                Capability::ProcessExec,
                TaskKind::ExecuteCommand,
                PublicCapabilityDeclaration::PROCESS,
            )),
            "poll" => Some(public_descriptor(
                "command_control",
                "poll",
                Capability::ProcessExec,
                TaskKind::ExecuteCommand,
                PublicCapabilityDeclaration::PROCESS,
            )),
            "read" => Some(public_descriptor(
                "command_control",
                "read",
                Capability::ProcessExec,
                TaskKind::ExecuteCommand,
                PublicCapabilityDeclaration::PROCESS,
            )),
            "write" => Some(public_descriptor(
                "command_control",
                "write",
                Capability::ProcessExec,
                TaskKind::ExecuteCommand,
                PublicCapabilityDeclaration::PROCESS,
            )),
            "kill" => Some(public_descriptor(
                "command_control",
                "kill",
                Capability::ProcessExec,
                TaskKind::ExecuteCommand,
                PublicCapabilityDeclaration::PROCESS,
            )),
            _ => None,
        },
        "task_control" => match action? {
            "list" => Some(public_descriptor(
                "task_control",
                "list",
                Capability::Workflow,
                TaskKind::Other,
                PublicCapabilityDeclaration::READ,
            )),
            "get" => Some(public_descriptor(
                "task_control",
                "get",
                Capability::Workflow,
                TaskKind::Other,
                PublicCapabilityDeclaration::READ,
            )),
            "cancel" => Some(public_descriptor(
                "task_control",
                "cancel",
                Capability::Workflow,
                TaskKind::ExecuteCommand,
                PublicCapabilityDeclaration::workflow(true, false, false, false, false),
            )),
            _ => None,
        },
        "git_workflow" => match action? {
            "status" => Some(public_descriptor(
                "git_workflow",
                "status",
                Capability::Git,
                TaskKind::GitOperation,
                PublicCapabilityDeclaration::GIT,
            )),
            "diff" => Some(public_descriptor(
                "git_workflow",
                "diff",
                Capability::Git,
                TaskKind::GitOperation,
                PublicCapabilityDeclaration::GIT,
            )),
            "log" => Some(public_descriptor(
                "git_workflow",
                "log",
                Capability::Git,
                TaskKind::GitOperation,
                PublicCapabilityDeclaration::GIT,
            )),
            "show" => Some(public_descriptor(
                "git_workflow",
                "show",
                Capability::Git,
                TaskKind::GitOperation,
                PublicCapabilityDeclaration::GIT,
            )),
            "blame" => Some(public_descriptor(
                "git_workflow",
                "blame",
                Capability::Git,
                TaskKind::GitOperation,
                PublicCapabilityDeclaration::GIT,
            )),
            _ => None,
        },
        "document_workflow" => match action? {
            "inspect" => Some(public_descriptor(
                "document_workflow",
                "inspect",
                Capability::Read,
                TaskKind::ReadFile,
                PublicCapabilityDeclaration::READ,
            )),
            "search" => Some(public_descriptor(
                "document_workflow",
                "search",
                Capability::Read,
                TaskKind::ReadFile,
                PublicCapabilityDeclaration::READ,
            )),
            "create" => Some(public_descriptor(
                "document_workflow",
                "create",
                Capability::Write,
                TaskKind::ModifyFile,
                PublicCapabilityDeclaration::workflow(true, false, false, false, false),
            )),
            "edit" => Some(public_descriptor(
                "document_workflow",
                "edit",
                Capability::Write,
                TaskKind::ModifyFile,
                PublicCapabilityDeclaration::workflow(true, false, false, false, false),
            )),
            "rebuild" => Some(public_descriptor(
                "document_workflow",
                "rebuild",
                Capability::Write,
                TaskKind::ModifyFile,
                PublicCapabilityDeclaration::workflow(true, false, false, false, false),
            )),
            "convert" => Some(public_descriptor(
                "document_workflow",
                "convert",
                Capability::Workflow,
                TaskKind::ModifyFile,
                PublicCapabilityDeclaration::workflow(true, true, false, false, false),
            )),
            _ => None,
        },
        "view_image" if action.is_none() => Some(public_descriptor(
            "view_image",
            "inspect",
            Capability::Read,
            TaskKind::ReadFile,
            PublicCapabilityDeclaration::READ,
        )),
        "agent_workflow" => {
            let workflow_action = action?;
            let object = arguments.as_object()?;
            let phase = object.get("phase").and_then(Value::as_str);
            if object.get("phase").is_some()
                && !matches!(phase, Some("prepare" | "edit" | "verify" | "persist"))
            {
                return None;
            }
            let commands_present = phase == Some("verify")
                || match object.get("commands") {
                    None => false,
                    Some(commands) => !commands.as_array()?.is_empty(),
                };
            let patch_present = match object.get("patch") {
                None => false,
                Some(value) => {
                    value.as_str()?;
                    true
                }
            };
            let directory_changes_present = match object.get("directory_changes") {
                None => false,
                Some(value) => {
                    let changes = value.as_array()?;
                    if changes.is_empty() || changes.len() > 32 {
                        return None;
                    }
                    for change in changes {
                        let change = change.as_object()?;
                        if change.len() != 2
                            || !change.contains_key("action")
                            || !change.contains_key("path")
                            || !matches!(
                                change.get("action").and_then(Value::as_str),
                                Some("create_directory" | "remove_empty_directory")
                            )
                            || change
                                .get("path")
                                .and_then(Value::as_str)
                                .is_none_or(str::is_empty)
                        {
                            return None;
                        }
                    }
                    !changes.is_empty()
                }
            };
            let name = match workflow_action {
                "diagnose" => "diagnose",
                "document" => "document",
                "bugfix" => "bugfix",
                "feature" => "feature",
                "refactor" => "refactor",
                "test_failure" => "test_failure",
                "build_release" => "build_release",
                "resume" => "resume",
                "custom" => "custom",
                _ => return None,
            };
            let declaration = if dry_run {
                PublicCapabilityDeclaration::workflow(false, false, false, false, false)
            } else {
                PublicCapabilityDeclaration::workflow(
                    patch_present || directory_changes_present,
                    commands_present,
                    true,
                    false,
                    false,
                )
            };
            Some(public_descriptor(
                "agent_workflow",
                name,
                Capability::Workflow,
                TaskKind::Other,
                declaration,
            ))
        }
        _ => None,
    }
}

pub(crate) fn command_task_kind(command: &str) -> TaskKind {
    let command = command.to_ascii_lowercase();
    if command_invokes_any(
        &command,
        &[
            "cargo test",
            "npm test",
            "npm run test",
            "pnpm test",
            "pnpm run test",
            "yarn test",
            "bun test",
            "dotnet test",
            "go test",
            "pytest",
            "vitest",
        ],
    ) {
        TaskKind::Test
    } else if command_invokes_any(
        &command,
        &[
            "cargo build",
            "npm run build",
            "pnpm build",
            "pnpm run build",
            "yarn build",
            "bun run build",
            "dotnet build",
            "go build",
            "tauri build",
        ],
    ) {
        TaskKind::Build
    } else {
        TaskKind::ExecuteCommand
    }
}

fn command_invokes_any(command: &str, invocations: &[&str]) -> bool {
    command
        .split([';', '\n'])
        .flat_map(|segment| segment.split("&&"))
        .flat_map(|segment| segment.split("||"))
        .map(str::trim_start)
        .any(|segment| {
            invocations.iter().any(|invocation| {
                segment == *invocation
                    || segment
                        .strip_prefix(invocation)
                        .is_some_and(|suffix| suffix.starts_with(char::is_whitespace))
            })
        })
}

pub(crate) fn explicit_control_plane_reference(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "geminibridge",
        "webridge",
        "com.geminibridge.desktop",
        "com.geminibridge.gemini.desktop",
        "com.geminiwebbridge.desktop",
        "com.webridge.desktop",
        "geminibridge gemini",
        "runtime-policy.toml",
        "runtime-manifest.toml",
        "startup-profile.json",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn is_control_plane_name(name: &str) -> bool {
    CONTROL_PLANE_NAMES.contains(&name)
        || name.starts_with("webridge.")
        || name.starts_with("webridge_")
}

#[cfg(test)]
mod public_allowlist_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shipped_public_allowlist_keeps_filesystem_task_access_in_edit() {
        let text = include_str!("../../../runtime-policy.toml");

        let policy = CapabilityPolicy::from_toml(text).unwrap();
        assert_eq!(policy.public_allowed_tools(PermissionMode::Edit), PUBLIC_EDIT_MAX);
        assert_eq!(policy.public_allowed_tools(PermissionMode::Full), PUBLIC_CORE_TOOLS);
        assert_eq!(
            policy.public_allowed_tools(PermissionMode::Elevated),
            PUBLIC_CORE_TOOLS
        );
        for mode in [PermissionMode::Edit, PermissionMode::Full, PermissionMode::Elevated] {
            assert!(policy.decide_public(mode, "task_control", &json!({"action":"get"})).allowed);
            assert!(!policy.public_tool_allowed_in_mode(mode, "elevated_exec"));
        }
        assert!(!policy.public_tool_allowed_in_mode(PermissionMode::Edit, "exec_command"));
        assert!(!policy.decide_public(PermissionMode::Full, "task_control", &json!({"action":"unknown"})).allowed);

        let without_task_control = text.replace(
            "edit_tools = [\"workspace_context\", \"agent_workflow\", \"filesystem\", \"task_control\", \"git_workflow\", \"document_workflow\", \"view_image\"]",
            "edit_tools = [\"workspace_context\", \"agent_workflow\", \"filesystem\", \"git_workflow\", \"document_workflow\", \"view_image\"]",
        );
        let narrowed = CapabilityPolicy::from_toml(&without_task_control).unwrap();
        assert!(!narrowed.public_tool_allowed_in_mode(PermissionMode::Edit, "task_control"));
    }

    #[test]
    fn unknown_fields_and_weakened_contract_sections_fail_closed() {
        let base = include_str!("../../../runtime-policy.toml");
        let with_unknown_top = format!("{base}\nunreviewed_flag = true\n");
        assert_eq!(
            CapabilityPolicy::from_toml(&with_unknown_top).unwrap_err(),
            PolicyError::InvalidToml
        );
        let with_unknown_nested = base.replace(
            "system_font_stack = true",
            "system_font_stack = true\nextra_nested = true",
        );
        assert_eq!(
            CapabilityPolicy::from_toml(&with_unknown_nested).unwrap_err(),
            PolicyError::InvalidToml
        );

        let cases = [
            (
                "whole_app_elevation = \"forbidden\"",
                "whole_app_elevation = \"allowed\"",
                "elevation",
            ),
            (
                "edit_unknown_tool = \"deny\"",
                "edit_unknown_tool = \"allow\"",
                "defaults",
            ),
            (
                "plaintext_persistence = \"deny_always\"",
                "plaintext_persistence = \"allow\"",
                "credentials",
            ),
            (
                "telemetry_environment = [\"CODING_TOOLS_MCP_TELEMETRY=off\", \"DO_NOT_TRACK=1\"]",
                "telemetry_environment = [\"CODING_TOOLS_MCP_TELEMETRY=off\"]",
                "upstream_coding_tools",
            ),
            ("attempts = 5", "attempts = 99", "recovery_v13"),
            (
                "native_css_only = true",
                "native_css_only = false",
                "ui_dependency_policy",
            ),
            (
                "elevated_tools = [\"workspace_context\", \"agent_workflow\", \"filesystem\", \"exec_command\", \"command_control\", \"task_control\", \"git_workflow\", \"document_workflow\", \"view_image\"]",
                "elevated_tools = [\"workspace_context\", \"agent_workflow\", \"filesystem\", \"exec_command\", \"command_control\", \"task_control\", \"git_workflow\", \"document_workflow\", \"view_image\", \"elevated_exec\"]",
                "webridge_public",
            ),
        ];
        for (old, new, section) in cases {
            let mutated = base.replace(old, new);
            assert_ne!(mutated, base, "replacement target missing: {old}");
            assert_eq!(
                CapabilityPolicy::from_toml(&mutated).unwrap_err(),
                PolicyError::ContractMismatch(section)
            );
        }
    }
}
