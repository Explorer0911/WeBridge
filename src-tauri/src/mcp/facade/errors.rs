use std::fmt;
use serde_json::{Value, json};
use crate::diagnostics::error::{ErrorDiagnostic, from_canonical_code};
use crate::execution::policy::DenyReason;
use crate::state::Capability;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FacadeErrorCode {
    InvalidArgument,
    NotFound,
    WorkspaceDenied,
    CapabilityDenied,
    PolicyDenied,
    InvalidShellSyntax,
    ElevatedOperationNotReviewed,
    PrivilegedRouteNotAvailable,
    ElevationRequired,
    ProcessFailed,
    ProcessTimedOut,
    ProcessCancelled,
    OperationTimedOut,
    QueueCapacityExceeded,
    TaskIdRequired,
    TaskNotOwned,
    SessionUnavailable,
    OutputNotFound,
    OutputTruncated,
    RuntimeUnavailable,
    CapabilityUnavailable,
    RuntimeProtocolMismatch,
    RuntimeCapabilityMismatch,
    FileChanged,
    PatchConflict,
    AmbiguousMatch,
    Internal,
}

impl FacadeErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "InvalidArgument",
            Self::NotFound => "NotFound",
            Self::WorkspaceDenied => "WorkspaceDenied",
            Self::CapabilityDenied => "CapabilityDenied",
            Self::PolicyDenied => "PolicyDenied",
            Self::InvalidShellSyntax => "InvalidShellSyntax",
            Self::ElevatedOperationNotReviewed => "ElevatedOperationNotReviewed",
            Self::PrivilegedRouteNotAvailable => "PrivilegedRouteUnavailable",
            Self::ElevationRequired => "ElevationRequired",
            Self::ProcessFailed => "ProcessFailed",
            Self::ProcessTimedOut => "ProcessTimedOut",
            Self::ProcessCancelled => "ProcessCancelled",
            Self::OperationTimedOut => "OperationTimedOut",
            Self::QueueCapacityExceeded => "QueueCapacityExceeded",
            Self::TaskIdRequired => "TaskIdRequired",
            Self::TaskNotOwned => "TaskNotOwned",
            Self::SessionUnavailable => "SessionUnavailable",
            Self::OutputNotFound => "OutputNotFound",
            Self::OutputTruncated => "OutputTruncated",
            Self::RuntimeUnavailable => "RuntimeUnavailable",
            Self::CapabilityUnavailable => "CapabilityUnavailable",
            Self::RuntimeProtocolMismatch => "RuntimeProtocolMismatch",
            Self::RuntimeCapabilityMismatch => "RuntimeCapabilityMismatch",
            Self::FileChanged => "FileChanged",
            Self::PatchConflict => "PatchConflict",
            Self::AmbiguousMatch => "AmbiguousMatch",
            Self::Internal => "Internal",
        }
    }
}

impl FacadeErrorCode {
    pub(super) const fn safe_rule_category(self) -> &'static str {
        match self {
            Self::WorkspaceDenied => "workspace_boundary",
            Self::PolicyDenied | Self::CapabilityDenied | Self::TaskNotOwned => "policy",
            Self::InvalidShellSyntax => "shell_syntax",
            Self::ElevatedOperationNotReviewed
            | Self::PrivilegedRouteNotAvailable
            | Self::ElevationRequired => "privileged_route",
            Self::RuntimeUnavailable
            | Self::CapabilityUnavailable
            | Self::RuntimeProtocolMismatch
            | Self::RuntimeCapabilityMismatch => "runtime",
            Self::ProcessTimedOut => "process_timeout",
            Self::OperationTimedOut => "command_runtime",
            Self::ProcessFailed
            | Self::ProcessCancelled
            | Self::QueueCapacityExceeded
            | Self::SessionUnavailable
            | Self::OutputTruncated => "command_runtime",
            Self::OutputNotFound => "request",
            Self::FileChanged | Self::PatchConflict | Self::AmbiguousMatch => "edit_conflict",
            Self::InvalidArgument | Self::NotFound | Self::TaskIdRequired | Self::Internal => {
                "request"
            }
        }
    }

    pub(super) const fn safe_remediation(self) -> &'static str {
        match self {
            Self::WorkspaceDenied => "使用当前 active workspace 内的相对路径",
            Self::PolicyDenied | Self::CapabilityDenied => {
                "查看 workspace_context.capabilities 或使用 dry_run 获取允许路线"
            }
            Self::InvalidShellSyntax => "按所选 Windows Shell 的原生语法修正命令",
            Self::ElevatedOperationNotReviewed => {
                "使用允许列表中的程序、参数与工作目录提交管理员操作"
            }
            Self::PrivilegedRouteNotAvailable | Self::ElevationRequired => {
                "检查 workspace_context 中的权限模式与管理员路由状态"
            }
            Self::RuntimeUnavailable
            | Self::CapabilityUnavailable
            | Self::RuntimeProtocolMismatch
            | Self::RuntimeCapabilityMismatch => {
                "查看 workspace_context.shell_discovery 与运行时诊断"
            }
            Self::ProcessTimedOut => "提高 timeout_ms 或缩小单次任务",
            Self::OperationTimedOut => {
                "命令控制请求已达到 wait_ms 预算；稍后 poll 以观察同一 Execution"
            }
            Self::ProcessCancelled => "重新发起命令",
            Self::QueueCapacityExceeded => "等待其他任务完成后重试",
            Self::TaskIdRequired => "指定当前 MCP Session 拥有的 task_id",
            Self::TaskNotOwned => "使用当前 MCP Session 拥有且尚未终止的 task_id",
            Self::SessionUnavailable => "重新执行命令以创建新会话",
            Self::OutputNotFound => "使用命令返回的有效 output_ref，或重新执行命令生成新输出",
            Self::OutputTruncated => {
                "若返回 output_ref 则分页读取；否则提高 max_bytes 或 resize 后重试"
            }
            Self::FileChanged
            | Self::PatchConflict
            | Self::AmbiguousMatch
            | Self::ProcessFailed
            | Self::InvalidArgument
            | Self::NotFound
            | Self::Internal => "检查参数与返回的稳定错误信息",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacadeError {
    pub code: FacadeErrorCode,
    pub message: &'static str,
    pub retryable: bool,
    diagnostic: Option<ErrorDiagnostic>,
    details: Value,
}

impl FacadeError {
    pub const fn new(code: FacadeErrorCode, message: &'static str, retryable: bool) -> Self {
        Self {
            code,
            message,
            retryable,
            diagnostic: None,
            details: Value::Null,
        }
    }

    pub fn with_diagnostic(mut self, diagnostic: ErrorDiagnostic) -> Self {
        self.diagnostic = Some(diagnostic);
        self
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }

    pub fn to_mcp_result(&self) -> Value {
        let diagnostic = self
            .diagnostic
            .clone()
            .unwrap_or_else(|| from_canonical_code(self.code.as_str()));
        json!({
            "content": [{"type":"text","text":self.message}],
            "structuredContent": {
                "ok": false,
                "state":"failed",
                "summary":self.message,
                "task_id":Value::Null,
                "warnings":[],
                "next_step":Value::Null,
                "output_refs":[],
                "data":Value::Null,
                "error": {
                    "code": self.code.as_str(),
                    "error_code": diagnostic.error_code.as_str(),
                    "phase": diagnostic.phase.as_str(),
                    "cause": diagnostic.cause,
                    "http_status": diagnostic.http_status,
                    "message": self.message,
                    "retryable": self.retryable,
                    "rule_category": self.code.safe_rule_category(),
                    "remediation": self.code.safe_remediation(),
                    "details": self.details
                }
            },
            "isError": true
        })
    }
}

impl fmt::Display for FacadeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for FacadeError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FacadeDenied {
    pub reason: DenyReason,
    pub capability: Capability,
}

impl FacadeDenied {
    pub fn to_mcp_result(self) -> Value {
        let (code, message, retryable) = match self.reason {
            DenyReason::VerbatimExecutionPath => (
                FacadeErrorCode::WorkspaceDenied,
                "工作区路径参数无效",
                false,
            ),
            DenyReason::ElevatedExecNotReviewed => (
                FacadeErrorCode::ElevatedOperationNotReviewed,
                "管理员操作未通过允许列表审核",
                false,
            ),
            DenyReason::PrivilegedRouteNotAvailable => (
                FacadeErrorCode::PrivilegedRouteNotAvailable,
                "该操作需要受控管理员路由",
                false,
            ),
            DenyReason::UnknownTool | DenyReason::NetworkRouteNotAvailable => (
                FacadeErrorCode::CapabilityDenied,
                "请求的能力当前不可用",
                false,
            ),
            DenyReason::ControlPlane
            | DenyReason::ToolNotAllowedInMode
            | DenyReason::IndirectProcessExecInEdit
            | DenyReason::IndirectControlPlane
            | DenyReason::IndirectUnknownCapability => (
                FacadeErrorCode::PolicyDenied,
                "请求被 WeBridge 权限策略拒绝",
                false,
            ),
        };
        FacadeError::new(code, message, retryable).to_mcp_result()
    }
}

#[derive(Debug)]
pub enum FacadeCallError {
    Denied(FacadeDenied),
}
