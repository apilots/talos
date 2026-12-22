use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_error::{TalosError, TalosResult};
use ts_rs::TS;

#[path = "user_action_form.rs"]
mod form;
pub use form::{
    UserFormField, UserFormFieldKind, UserFormNumber, UserFormOption, UserFormParams,
    UserFormResponse, UserFormTextFormat, UserFormValue, MAX_SAFE_FORM_INTEGER,
    MIN_SAFE_FORM_INTEGER,
};

/// Product permission mode selected for a Session.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum UserPermissionMode {
    AskForApproval,
    ApproveForMe,
    #[default]
    FullAccess,
}

impl UserPermissionMode {
    pub const ALL: [Self; 3] = [Self::AskForApproval, Self::ApproveForMe, Self::FullAccess];
}

impl From<&talos_config::ToolUserPermissionModeConfig> for UserPermissionMode {
    fn from(value: &talos_config::ToolUserPermissionModeConfig) -> Self {
        match value {
            talos_config::ToolUserPermissionModeConfig::AskForApproval => Self::AskForApproval,
            talos_config::ToolUserPermissionModeConfig::ApproveForMe => Self::ApproveForMe,
            talos_config::ToolUserPermissionModeConfig::FullAccess => Self::FullAccess,
        }
    }
}

/// Current user action exposed across Service, protocol, SDK, and client boundaries.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct PendingUserAction {
    pub action_id: String,
    pub call_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub item_id: Option<String>,
    pub state: UserActionState,
    pub params: UserActionParams,
}

/// Typed parameters needed to render and resume a user action.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", content = "params", rename_all = "camelCase")]
pub enum UserActionParams {
    DynamicToolResult(DynamicToolResultParams),
    Question(QuestionParams),
    Form(UserFormParams),
    SandboxApproval(SandboxApprovalParams),
    ExternalPermission(ExternalPermissionParams),
}

/// Typed response accepted by the user-action service.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", content = "response", rename_all = "camelCase")]
pub enum UserActionResponse {
    DynamicToolResult(DynamicToolResult),
    Question(QuestionAnswer),
    Form(UserFormResponse),
    SandboxApproval(SandboxApprovalDecision),
    ExternalPermission(ExternalPermissionResponse),
}

/// A native permission decision requested by an external Agent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalPermissionParams {
    pub title: String,
    pub description: Option<String>,
    pub subject: Option<Box<ExternalPermissionSubject>>,
    pub options: Vec<ExternalPermissionOption>,
}

/// Displayable facts supplied by the external Agent, without a Talos sandbox grant.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum ExternalPermissionSubject {
    ToolCall {
        #[schemars(rename = "callId")]
        #[ts(rename = "callId")]
        call_id: String,
        title: Option<String>,
    },
    Command {
        command: String,
        cwd: String,
        #[schemars(rename = "toolCallId")]
        #[ts(rename = "toolCallId")]
        tool_call_id: Option<String>,
        #[schemars(rename = "terminalId")]
        #[ts(rename = "terminalId")]
        terminal_id: Option<String>,
    },
    Other {
        kind: String,
    },
}

/// Original native option identity and presentation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalPermissionOption {
    pub id: String,
    pub label: String,
    pub kind: ExternalPermissionOptionKind,
}

/// Unknown native options retain their identity without implying approval semantics.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum ExternalPermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    Unknown,
}

/// Permission responses preserve the native selection and cannot contain free-form text.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum ExternalPermissionResponse {
    SelectedOption {
        #[schemars(rename = "optionId")]
        #[ts(rename = "optionId")]
        option_id: String,
    },
    Cancelled,
}

/// Durable lifecycle state of a user action.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum UserActionState {
    Pending,
    ResponseAccepted,
    Resuming,
    ResumeFailed,
    ExecutionUnknown,
    Resolved,
    Cancelled,
}

/// Durable Timeline projection for a requested or finished user action.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TimelineUserActionEvent {
    Requested {
        action: PendingUserAction,
    },
    Finished {
        action_id: String,
        state: UserActionState,
        #[serde(default)]
        #[ts(optional)]
        response: Option<UserActionResponse>,
    },
}

/// Parameters for an existing Dynamic Tool result request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct DynamicToolResultParams {
    pub tool_name: String,
}

/// Result submitted by an external Dynamic Tool consumer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct DynamicToolResult {
    pub output: String,
    pub success: bool,
}

/// Model-authored semantic question shown to the user.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct QuestionParams {
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
}

/// One mutually exclusive answer offered by a semantic question.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct QuestionOption {
    pub id: String,
    pub label: String,
    pub description: String,
}

/// Selected or free-form answer to a semantic question.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum QuestionAnswer {
    SelectedOption {
        #[schemars(rename = "optionId")]
        option_id: String,
    },
    FreeForm {
        text: String,
    },
}

/// Runtime-authored execution approval presented to the user.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct SandboxApprovalParams {
    pub tool_name: String,
    pub reason: SandboxApprovalReason,
    pub presentation: SandboxApprovalPresentation,
    pub available_decisions: Vec<SandboxApprovalDecision>,
}

/// Stable reason category for an execution approval.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SandboxApprovalReason {
    SessionCommunication,
    NetworkAccess,
    FileSystemAccessOutsideWorkspace,
    SandboxBypass,
    RiskyCommand,
}

/// User-facing facts for the exact requested execution capability.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SandboxApprovalPresentation {
    SessionSend {
        #[serde(rename = "sessionId")]
        #[schemars(rename = "sessionId")]
        session_id: String,
        input: crate::SessionSendInput,
    },
    Command {
        command: String,
        cwd: String,
        #[serde(default)]
        #[ts(optional)]
        #[schemars(rename = "riskSummary")]
        risk_summary: Option<String>,
    },
    FileSystem {
        operation: SandboxFileOperation,
        paths: Vec<String>,
    },
    Network {
        scope: String,
    },
}

/// Filesystem operation displayed by a sandbox approval.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SandboxFileOperation {
    Read,
    Write,
}

/// Fixed decision accepted for a sandbox approval.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SandboxApprovalDecision {
    AllowOnce,
    Deny,
    Cancel,
}

impl UserActionParams {
    /// Validate a typed response against the exact pending action.
    pub fn validate_response(&self, response: &UserActionResponse) -> TalosResult<()> {
        match (self, response) {
            (UserActionParams::DynamicToolResult(_), UserActionResponse::DynamicToolResult(_)) => {
                Ok(())
            }
            (UserActionParams::Question(params), UserActionResponse::Question(answer)) => {
                match answer {
                    QuestionAnswer::SelectedOption { option_id } => {
                        if !params.options.iter().any(|option| option.id == *option_id) {
                            return Err(TalosError::new(
                                talos_error::ErrorCode::InvalidRequest,
                                format!("question option `{option_id}` does not exist"),
                            ));
                        }
                    }
                    QuestionAnswer::FreeForm { text } => {
                        if text.trim().is_empty() || text.len() > 4096 {
                            return Err(TalosError::new(
                                talos_error::ErrorCode::InvalidRequest,
                                "question free-form answer must contain 1 to 4096 bytes",
                            ));
                        }
                    }
                }
                Ok(())
            }
            (UserActionParams::Form(params), UserActionResponse::Form(form_response)) => {
                params.validate_response(form_response)
            }
            (
                UserActionParams::SandboxApproval(params),
                UserActionResponse::SandboxApproval(decision),
            ) => {
                if !params.available_decisions.contains(decision) {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        format!("sandbox approval decision `{decision:?}` is not available"),
                    ));
                }
                Ok(())
            }
            (
                Self::ExternalPermission(params),
                UserActionResponse::ExternalPermission(response),
            ) => {
                if let ExternalPermissionResponse::SelectedOption { option_id } = response {
                    if !params.options.iter().any(|option| option.id == *option_id) {
                        return Err(TalosError::new(
                            talos_error::ErrorCode::InvalidRequest,
                            format!("external permission option `{option_id}` does not exist"),
                        ));
                    }
                }
                Ok(())
            }
            _ => Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "user action response variant does not match its parameters",
            )),
        }
    }
}

#[cfg(test)]
#[path = "user_action_tests.rs"]
mod tests;
