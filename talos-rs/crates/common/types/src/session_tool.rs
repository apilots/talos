//! Execution-local Session operations consumed by the Kernel `session` Tool.
use crate::{
    AgentCaller, AgentTurnRef, SandboxApprovalDecision, SessionSendInput, SessionSendResponse,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Model-facing Session Tool actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SessionToolAction {
    List {
        #[serde(default)]
        #[schemars(rename = "sessionId")]
        session_id: Option<String>,
        #[serde(default)]
        #[schemars(rename = "projectId")]
        project_id: Option<String>,
        #[serde(default)]
        cursor: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    Search {
        query: String,
        #[serde(default)]
        #[schemars(rename = "projectId")]
        project_id: Option<String>,
        #[serde(default)]
        cursor: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    Read {
        #[schemars(rename = "sessionId")]
        session_id: String,
        #[serde(default)]
        cursor: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
    Send {
        #[schemars(rename = "sessionId")]
        session_id: String,
        input: SessionSendInput,
    },
}

/// Trusted execution-local list request constructed from live invocation context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionToolListRequest {
    pub caller: AgentCaller,
    pub max_output_bytes: usize,
    pub user_id: String,
    pub requested_session_id: Option<String>,
    pub requested_project_id: Option<String>,
    /// Present only for search, which matches a literal title substring.
    pub query: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

/// Primary Session summary projected to the Kernel `session` Tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionToolListItem {
    pub session_id: String,
    pub title: String,
    pub has_active_turn: bool,
}

/// Paginated primary Session list response returned by the Kernel `session` Tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionToolListResult {
    pub data: Vec<SessionToolListItem>,
    pub next_cursor: Option<String>,
}

/// Trusted execution-local read request constructed from live invocation context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionToolReadRequest {
    pub caller: AgentCaller,
    pub user_id: String,
    pub max_output_bytes: usize,
    pub session_id: String,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

/// Canonical message author role projected by the Kernel `session` Tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SessionToolReadRole {
    User,
    Agent,
}

/// Projected canonical message item returned by `session` `read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionToolReadItem {
    pub turn: AgentTurnRef,
    pub message_id: String,
    pub role: SessionToolReadRole,
    pub text: String,
    pub truncated: bool,
}

/// Paginated canonical message response returned by the Kernel `session` Tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionToolReadResult {
    pub data: Vec<SessionToolReadItem>,
    pub next_cursor: Option<String>,
    pub active_turn: Option<AgentTurnRef>,
}

/// External execution policy; never deserialized from model arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionToolSendPolicy {
    Allow,
    Deny,
    RequireConfirmation,
}

/// Typed response carrying the original committed approval scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionToolSendApproval {
    pub request_fingerprint: String,
    pub decision: SandboxApprovalDecision,
}

/// Trusted invocation context for an execution-local send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionToolSendRequest {
    pub caller: AgentCaller,
    pub user_id: String,
    pub call_id: String,
    pub session_id: String,
    pub input: SessionSendInput,
    pub policy: SessionToolSendPolicy,
    pub approval: Option<SessionToolSendApproval>,
}

/// The execution runtime confirms admission or requests approval for this invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionToolSendResult {
    Sent(SessionSendResponse),
    RequiresConfirmation { request_fingerprint: String },
}
