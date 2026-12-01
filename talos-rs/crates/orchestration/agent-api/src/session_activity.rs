//! Session-lifetime activity remains independent of foreground Turn settlement.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use ts_rs::TS;

pub const MAX_SESSION_TERMINAL_OUTPUT_BYTES: usize = 64 * 1024;
pub const MAX_SESSION_ACTIVITY_ENTITIES: usize = 256;

/// Foreground state reported by an Agent, independent of background work.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentForegroundState {
    Running,
    Idle,
    RequiresAction,
    #[default]
    Unknown,
}

/// Session-local entity namespace within one authorized product Session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentActivityScope {
    Root,
    Child {
        #[ts(rename = "sessionId")]
        session_id: String,
    },
}

/// An entity that can receive a narrowly scoped cancellation request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentActivityTarget {
    /// Cancel the native root foreground, including work resumed without a live Talos Turn.
    Foreground,
    ToolCall {
        scope: AgentActivityScope,
        #[ts(rename = "toolCallId")]
        tool_call_id: String,
    },
    Terminal {
        scope: AgentActivityScope,
        #[ts(rename = "terminalId")]
        terminal_id: String,
    },
    Child {
        #[ts(rename = "sessionId")]
        session_id: String,
    },
}

/// A reference in the Agent's authoritative background-work snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentBackgroundWork {
    ToolCall {
        #[ts(rename = "toolCallId")]
        tool_call_id: String,
    },
    Terminal {
        #[ts(rename = "terminalId")]
        terminal_id: String,
    },
    Child {
        #[ts(rename = "sessionId")]
        session_id: String,
    },
    Other {
        kind: String,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentSessionToolStatus {
    Pending,
    Running,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl AgentSessionToolStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionTool {
    pub tool_call_id: String,
    pub title: Option<String>,
    pub status: AgentSessionToolStatus,
    pub cancellable: bool,
    // ToolArguments already includes null in TypeScript's unknown type.
    #[ts(type = "ToolArguments")]
    pub arguments: Option<talos_types::ToolArguments>,
    pub result: Option<crate::AgentToolResult>,
    pub references: Vec<AgentToolReference>,
    pub locations: Vec<AgentToolLocation>,
}

/// A display reference, never an implicit grant to control the referenced entity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentToolReference {
    Terminal {
        #[ts(rename = "terminalId")]
        terminal_id: String,
    },
    Child {
        #[ts(rename = "sessionId")]
        session_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentToolLocation {
    pub path: String,
    pub line: Option<u32>,
}

/// A display-only terminal snapshot. Output bytes are never decoded per chunk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionTerminal {
    pub terminal_id: String,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub output: Vec<u8>,
    pub output_truncated: bool,
    /// Presence means exited even when both exit-code and signal are unknown.
    pub exit_status: Option<AgentTerminalExitStatus>,
    pub size: Option<AgentTerminalSize>,
    pub cancellable: bool,
}

#[serde_as]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentTerminalExitStatus {
    #[serde_as(as = "Option<serde_with::DisplayFromStr>")]
    #[schemars(with = "Option<String>")]
    #[ts(type = "string | null")]
    pub exit_code: Option<i64>,
    pub signal: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentTerminalSize {
    pub columns: u32,
    pub rows: u32,
}

/// Message identity remains meaningful when an authoritative snapshot clears its blocks.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentSessionMessageKind {
    User,
    Assistant,
    Reasoning,
}

/// Session-owned content without an invented Turn or message lifecycle.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionMessage {
    #[serde(default)]
    pub truncated: bool,
    pub message_id: String,
    pub kind: AgentSessionMessageKind,
    pub blocks: Vec<crate::AgentMessageBlockContent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionChild {
    #[serde(default)]
    pub messages_truncated: bool,
    pub presentation: crate::AgentSessionPresentation,
    pub session_id: String,
    /// None identifies a direct child of the root external session.
    pub parent_session_id: Option<String>,
    pub messages: Vec<AgentSessionMessage>,
    pub tools: Vec<AgentSessionTool>,
    pub terminals: Vec<AgentSessionTerminal>,
    pub background: Option<Vec<AgentBackgroundWork>>,
    pub title: Option<String>,
    pub foreground: AgentForegroundState,
    /// None means background activity was not reported by the child.
    pub background_running: Option<bool>,
    pub cancellable: bool,
}

/// Complete bounded state, retained separately from immutable Turn messages.
/// None means background work was not reported; Some(empty) means none is running.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionActivity {
    #[serde(default)]
    pub messages_truncated: bool,
    /// Older retained snapshots do not establish that a connection is still live.
    #[serde(default)]
    pub connection: crate::AgentSessionConnectionState,
    pub presentation: crate::AgentSessionPresentation,
    pub foreground: AgentForegroundState,
    pub background: Option<Vec<AgentBackgroundWork>>,
    pub tools: Vec<AgentSessionTool>,
    pub terminals: Vec<AgentSessionTerminal>,
    pub children: Vec<AgentSessionChild>,
    pub pending_actions: Vec<talos_types::PendingUserAction>,
    pub messages: Vec<AgentSessionMessage>,
}

#[path = "session_activity_validation.rs"]
mod validation;

/// Monotonic revision of the latest retained activity snapshot within one Session generation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionActivityCursor {
    pub session_id: String,
    #[ts(type = "number")]
    pub generation: u64,
    #[ts(type = "number")]
    pub offset: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionActivityEvent {
    pub cursor: AgentSessionActivityCursor,
    #[ts(type = "number")]
    pub occurred_at: i64,
    pub activity: AgentSessionActivity,
}

/// Read Session-owned activity through the product's authorization boundary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionActivityRequest {
    pub session_id: String,
}

/// Request cancellation in the exact observed Session generation.
/// Success acknowledges the request; subsequent activity confirms the outcome.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelSessionActivityRequest {
    pub session_id: String,
    #[ts(type = "number")]
    pub generation: u64,
    pub target: AgentActivityTarget,
}

/// Respond to a Session-owned action without admitting a new foreground Turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RespondSessionActivityRequest {
    pub session_id: String,
    #[ts(type = "number")]
    pub generation: u64,
    pub action_id: String,
    pub response: talos_types::UserActionResponse,
}

#[cfg(test)]
#[path = "session_activity_tests.rs"]
mod tests;
