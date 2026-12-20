use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::AgentTurnRef;

/// Tagged payload accepted by `session/send`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum SessionSendInput {
    /// Direct text message with no source Session.
    Text { text: String },
    /// Immutable forward reference to a completed visible message.
    Forward {
        turn: AgentTurnRef,
        #[serde(rename = "messageId")]
        message_id: String,
    },
}

/// Authenticated client request to deliver a text or forwarded message to an existing Session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionSendRequest {
    pub client_request_id: String,
    pub session_id: String,
    pub input: SessionSendInput,
}

/// Confirmed destination input and the Turn accepting it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionSendResponse {
    pub message_id: String,
    pub turn: AgentTurnRef,
}

/// History never exposes the source Session or its owner's identity.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SessionMessageAuthor {
    User,
    Agent,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionHistoryInput {
    pub message_id: String,
    pub original_message_id: String,
    pub author: SessionMessageAuthor,
    pub sender: SessionMessageAuthor,
}
