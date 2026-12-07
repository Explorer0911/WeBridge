use std::collections::HashSet;

use serde::Deserialize;

use crate::PINNED_CODING_TOOLS_VERSION;

use super::{CapabilityPolicy, PUBLIC_CORE_TOOLS, PUBLIC_EDIT_MAX, PolicyError};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyDocument {
    schema_version: u32,
    runtime_version: String,
    status: String,
    edit_allowed_tools: Vec<String>,
    full_allowed_tools: Vec<String>,
    elevated_allowed_tools: Vec<String>,
    blocked_tools: Vec<String>,
    capabilities: CapabilitySection,
    enforcement: EnforcementSection,
    upstream_coding_tools: UpstreamSection,
    elevation: ElevationSection,
    defaults: DefaultsSection,
    credentials: CredentialsSection,
    workspace_registry: WorkspaceSection,
    elevated_exec: ElevatedExecSection,
    administrator_gateway: AdministratorGatewaySection,
    webridge_public: WeBridgePublicSection,
    recovery_v13: RecoveryV13Section,
    ui_dependency_policy: UiDependencyPolicySection,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WeBridgePublicSection {
    edit_tools: Vec<String>,
    full_tools: Vec<String>,
    elevated_tools: Vec<String>,
    unknown_action: String,
    network: String,
    privilege: String,
    control_plane: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CapabilitySection {
    unknown: String,
    process_exec_in_edit: String,
    process_exec_in_full: String,
    elevated_exec_in_edit: String,
    elevated_exec_in_full: String,
    elevated_exec_in_elevated: String,
    workflow_with_process_exec_in_edit: String,
    control_plane: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ElevatedExecSection {
    enabled: bool,
    canonical_request: String,
    shell_true_default: bool,
    requires_broker: bool,
    requires_explicit_elevated_mode: bool,
    timeout_required: bool,
    output_limit_required: bool,
    cancellation_required: bool,
    redaction_required: bool,
    review_model: String,
    arbitrary_programs: String,
    shells_and_interpreters: String,
    control_plane_mutation: String,
    workdir_policy: String,
    reviewed_actions: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AdministratorGatewaySection {
    route: String,
    token_scope: String,
    direct_process: String,
    shell: String,
    filesystem: String,
    system_management_identity: String,
    arbitrary_shell_executable_path: String,
    control_plane_mutation: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnforcementSection {
    tools_list_filter: String,
    tools_call_check: String,
    implementation: String,
    privileged_route: String,
    upstream_direct_tunnel_target: String,
    unknown_tool: String,
    request_permissions: String,
    transitive_tool_capability_declaration: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpstreamSection {
    permission_mode: String,
    dangerously_skip_all_permissions: bool,
    telemetry: String,
    telemetry_environment: Vec<String>,
    listener: String,
    internal_auth: String,
    direct_external_exposure: bool,
    authority_owner: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ElevationSection {
    whole_app_elevation: String,
    uac: String,
    ttl: String,
    automatic_background_uac: String,
    broker_network_listener: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DefaultsSection {
    edit_unknown_tool: String,
    full_unknown_tool: String,
    elevated_unknown_tool: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialsSection {
    plaintext_persistence: String,
    cli_argument_secret: String,
    frontend_persistence: String,
    diagnostic_secret: String,
    secure_backend_required: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryV13Section {
    automatic_reconnect: bool,
    attempts: u32,
    backoff_seconds: Vec<u32>,
    initial_failure_counts_as_attempt: bool,
    stop_after_exhaustion: bool,
    user_attention_event_after_exhaustion: bool,
    user_attention_event_once_per_generation: bool,
    manual_retry_starts_new_generation: bool,
    ui_notification_before_exhaustion: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UiDependencyPolicySection {
    apple_inspired: bool,
    native_css_only: bool,
    ui_component_library_for_visuals: String,
    animation_library_for_visuals: String,
    icon_package_for_visuals: String,
    css_framework_for_visuals: String,
    bundled_font_for_visuals: String,
    system_font_stack: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceSection {
    remembered_projects_are_authorized_roots: bool,
    max_active_authorized_roots: u32,
    mcp_mutation: String,
    filesystem_delete_on_remove: String,
    auto_select_other_after_active_remove: bool,
}

impl CapabilityPolicy {
    pub fn from_toml(text: &str) -> Result<Self, PolicyError> {
        let document: PolicyDocument =
            toml::from_str(text).map_err(|_| PolicyError::InvalidToml)?;
        validate_document(&document)?;
        let public_edit_allowed = document
            .webridge_public
            .edit_tools
            .into_iter()
            .collect::<HashSet<_>>();
        let public_full_allowed = document
            .webridge_public
            .full_tools
            .into_iter()
            .collect::<HashSet<_>>();
        let public_elevated_allowed = document
            .webridge_public
            .elevated_tools
            .into_iter()
            .collect::<HashSet<_>>();
        Ok(Self {
            edit_allowed: document.edit_allowed_tools.into_iter().collect(),
            full_allowed: document.full_allowed_tools.into_iter().collect(),
            elevated_allowed: document.elevated_allowed_tools.into_iter().collect(),
            blocked: document.blocked_tools.into_iter().collect(),
            public_edit_allowed,
            public_full_allowed,
            public_elevated_allowed,
        })
    }
}

fn exact_set(actual: &[String], expected: &[&str]) -> bool {
    let actual = actual.iter().map(String::as_str).collect::<HashSet<_>>();
    let expected = expected.iter().copied().collect::<HashSet<_>>();
    actual.len() == expected.len() && actual == expected
}

fn validate_document(document: &PolicyDocument) -> Result<(), PolicyError> {
    if document.schema_version != 7
        || document.runtime_version != PINNED_CODING_TOOLS_VERSION
        || document.status != "SCHEMA46_CURRENT_USER_EXECUTION_POLICY"
    {
        return Err(PolicyError::ContractMismatch("identity"));
    }
    let edit = [
        "server_info",
        "check_exec_environment",
        "get_default_cwd",
        "set_default_cwd",
        "read_file",
        "list_dir",
        "list_files",
        "search_text",
        "apply_patch",
        "git_status",
        "git_diff",
        "git_log",
        "git_show",
        "git_blame",
        "view_image",
    ];
    let full = [
        "server_info",
        "check_exec_environment",
        "get_default_cwd",
        "set_default_cwd",
        "read_file",
        "list_dir",
        "list_files",
        "search_text",
        "apply_patch",
        "exec_command",
        "write_stdin",
        "kill_session",
        "read_output",
        "git_status",
        "git_diff",
        "git_log",
        "git_show",
        "git_blame",
        "view_image",
    ];
    let elevated = [
        "server_info",
        "check_exec_environment",
        "get_default_cwd",
        "set_default_cwd",
        "read_file",
        "list_dir",
        "list_files",
        "search_text",
        "apply_patch",
        "exec_command",
        "write_stdin",
        "kill_session",
        "read_output",
        "git_status",
        "git_diff",
        "git_log",
        "git_show",
        "git_blame",
        "view_image",
        "elevated_exec",
    ];
    if !exact_set(&document.edit_allowed_tools, &edit) {
        return Err(PolicyError::ContractMismatch("edit_allowed_tools"));
    }
    if !exact_set(&document.full_allowed_tools, &full) {
        return Err(PolicyError::ContractMismatch("full_allowed_tools"));
    }
    if !exact_set(&document.elevated_allowed_tools, &elevated) {
        return Err(PolicyError::ContractMismatch("elevated_allowed_tools"));
    }
    if !exact_set(&document.blocked_tools, &["request_permissions"]) {
        return Err(PolicyError::ContractMismatch("blocked_tools"));
    }
    let public_edit = document
        .webridge_public
        .edit_tools
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    let public_full = document
        .webridge_public
        .full_tools
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    let public_elevated = document
        .webridge_public
        .elevated_tools
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    let public_core = PUBLIC_CORE_TOOLS.iter().copied().collect::<HashSet<_>>();
    let public_edit_max = PUBLIC_EDIT_MAX.iter().copied().collect::<HashSet<_>>();
    if !public_edit.is_subset(&public_edit_max)
        || !public_full.is_subset(&public_core)
        || !public_elevated.is_subset(&public_core)
        || !public_edit.is_subset(&public_full)
        || !public_full.is_subset(&public_elevated)
        || [&public_edit, &public_full, &public_elevated]
            .into_iter()
            .any(|tools| tools.contains("elevated_exec") || tools.contains("request_permissions"))
        || document.webridge_public.unknown_action != "deny"
        || document.webridge_public.network != "deny_unreviewed"
        || document.webridge_public.privilege != "broker_only"
        || document.webridge_public.control_plane != "deny_always"
    {
        return Err(PolicyError::ContractMismatch("webridge_public"));
    }
    if document.capabilities.unknown != "deny"
        || document.capabilities.process_exec_in_edit != "deny"
        || document.capabilities.process_exec_in_full != "current_user_token"
        || document.capabilities.elevated_exec_in_edit != "deny"
        || document.capabilities.elevated_exec_in_full != "deny"
        || document.capabilities.elevated_exec_in_elevated != "allow_if_reviewed_and_broker_active"
        || document.capabilities.workflow_with_process_exec_in_edit != "deny"
        || document.capabilities.control_plane != "deny_always"
    {
        return Err(PolicyError::ContractMismatch("capabilities"));
    }
    if !document.elevated_exec.enabled
        || document.elevated_exec.canonical_request != "structured_program_args"
        || document.elevated_exec.shell_true_default
        || !document.elevated_exec.requires_broker
        || !document.elevated_exec.requires_explicit_elevated_mode
        || !document.elevated_exec.timeout_required
        || !document.elevated_exec.output_limit_required
        || !document.elevated_exec.cancellation_required
        || !document.elevated_exec.redaction_required
        || document.elevated_exec.review_model != "exact_trusted_program_and_args"
        || document.elevated_exec.arbitrary_programs != "deny"
        || document.elevated_exec.shells_and_interpreters != "deny"
        || document.elevated_exec.control_plane_mutation != "deny_always"
        || document.elevated_exec.workdir_policy != "deny_unless_reviewed"
        || document.elevated_exec.reviewed_actions != ["windows_whoami_identity"]
    {
        return Err(PolicyError::ContractMismatch("elevated_exec"));
    }
    if document.administrator_gateway.route != "broker_only"
        || document.administrator_gateway.token_scope != "administrator_token"
        || document.administrator_gateway.direct_process != "structured_absolute_program_argv"
        || document.administrator_gateway.shell != "trusted_logical_selector_only"
        || document.administrator_gateway.filesystem != "structured_absolute_path_broker"
        || document.administrator_gateway.system_management_identity != "exact_system32"
        || document
            .administrator_gateway
            .arbitrary_shell_executable_path
            != "deny"
        || document.administrator_gateway.control_plane_mutation != "deny_always"
    {
        return Err(PolicyError::ContractMismatch("administrator_gateway"));
    }
    if document.enforcement.tools_list_filter != "ux_only"
        || document.enforcement.tools_call_check != "mandatory"
        || document.enforcement.implementation != "first_party_rust_mcp_guard"
        || document.enforcement.privileged_route != "broker_only"
        || document.enforcement.upstream_direct_tunnel_target != "forbidden"
        || document.enforcement.unknown_tool != "deny"
        || document.enforcement.request_permissions != "deny_always"
        || document.enforcement.transitive_tool_capability_declaration != "required"
    {
        return Err(PolicyError::ContractMismatch("enforcement"));
    }
    if document.upstream_coding_tools.permission_mode != "policy_neutral_behind_authenticated_guard"
        || !document
            .upstream_coding_tools
            .dangerously_skip_all_permissions
        || document.upstream_coding_tools.telemetry != "disabled"
        || !exact_set(
            &document.upstream_coding_tools.telemetry_environment,
            &["CODING_TOOLS_MCP_TELEMETRY=off", "DO_NOT_TRACK=1"],
        )
        || document.upstream_coding_tools.listener != "loopback_ephemeral"
        || document.upstream_coding_tools.internal_auth != "runtime_generated_bearer_required"
        || document.upstream_coding_tools.direct_external_exposure
        || document.upstream_coding_tools.authority_owner != "webridge_guard_only"
    {
        return Err(PolicyError::ContractMismatch("upstream_coding_tools"));
    }
    if document.elevation.whole_app_elevation != "forbidden"
        || document.elevation.uac != "explicit_user_action"
        || document.elevation.ttl != "none"
        || document.elevation.automatic_background_uac != "forbidden"
        || document.elevation.broker_network_listener != "forbidden"
    {
        return Err(PolicyError::ContractMismatch("elevation"));
    }
    if document.defaults.edit_unknown_tool != "deny"
        || document.defaults.full_unknown_tool != "deny"
        || document.defaults.elevated_unknown_tool != "deny"
    {
        return Err(PolicyError::ContractMismatch("defaults"));
    }
    if document.credentials.plaintext_persistence != "deny_always"
        || document.credentials.cli_argument_secret != "deny_always"
        || document.credentials.frontend_persistence != "deny_always"
        || document.credentials.diagnostic_secret != "deny_always"
        || !document.credentials.secure_backend_required
    {
        return Err(PolicyError::ContractMismatch("credentials"));
    }
    if document
        .workspace_registry
        .remembered_projects_are_authorized_roots
        || document.workspace_registry.max_active_authorized_roots != 1
        || document.workspace_registry.mcp_mutation != "deny_always"
        || document.workspace_registry.filesystem_delete_on_remove != "deny_always"
        || document
            .workspace_registry
            .auto_select_other_after_active_remove
    {
        return Err(PolicyError::ContractMismatch("workspace_registry"));
    }
    if !document.recovery_v13.automatic_reconnect
        || document.recovery_v13.attempts != 5
        || document.recovery_v13.backoff_seconds != [1, 2, 5, 10, 30]
        || document.recovery_v13.initial_failure_counts_as_attempt
        || !document.recovery_v13.stop_after_exhaustion
        || !document.recovery_v13.user_attention_event_after_exhaustion
        || !document.recovery_v13.user_attention_event_once_per_generation
        || !document.recovery_v13.manual_retry_starts_new_generation
        || document.recovery_v13.ui_notification_before_exhaustion != "deny"
    {
        return Err(PolicyError::ContractMismatch("recovery_v13"));
    }
    if !document.ui_dependency_policy.apple_inspired
        || !document.ui_dependency_policy.native_css_only
        || document.ui_dependency_policy.ui_component_library_for_visuals != "deny"
        || document.ui_dependency_policy.animation_library_for_visuals != "deny"
        || document.ui_dependency_policy.icon_package_for_visuals != "deny"
        || document.ui_dependency_policy.css_framework_for_visuals != "deny"
        || document.ui_dependency_policy.bundled_font_for_visuals != "deny"
        || !document.ui_dependency_policy.system_font_stack
    {
        return Err(PolicyError::ContractMismatch("ui_dependency_policy"));
    }
    Ok(())
}
