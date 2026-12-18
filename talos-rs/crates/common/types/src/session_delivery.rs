use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AgentRef, AgentTurnRef};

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

/// Durable admission status returned on a `session/send` receipt.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum SessionDeliveryStatus {
    Pending,
    Admitted { turn: AgentTurnRef },
    Rejected { reason: String },
}

/// Receipt returned upon durable delivery reservation or idempotent replay.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionSendResponse {
    pub delivery_id: String,
    pub message_id: String,
    pub status: SessionDeliveryStatus,
}

/// Verified requester that initiated a Session delivery.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum SessionDeliveryTriggerSource {
    User {
        #[serde(rename = "userId")]
        user_id: String,
    },
    Agent {
        agent: AgentRef,
    },
}

/// Verified original author of the delivered message content.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum SessionDeliveryAuthor {
    User {
        #[serde(rename = "userId")]
        user_id: String,
    },
    Agent {
        #[serde(rename = "agentId")]
        agent_id: String,
    },
}

/// Authorized delivery attribution projected onto `SessionHistoryTurn.deliveryInput`.
///
/// Inaccessible details are omitted rather than disclosing unauthorized references.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionDeliveryInput {
    pub delivery_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub trigger_source: Option<SessionDeliveryTriggerSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub author: Option<SessionDeliveryAuthor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub source_turn: Option<AgentTurnRef>,
}

#[cfg(test)]
#[path = "session_delivery_tests.rs"]
mod tests;

/// Authorized local attribution metadata exchanged by the embedded Worker and product service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedDeliveryAttribution {
    pub delivery_id: String,
    pub target_session_id: String,
    pub target_generation: u64,
    pub admitted_turn_id: Option<String>,
    pub trigger_source: SessionDeliveryTriggerSource,
    pub message_id: String,
    pub author: SessionDeliveryAuthor,
    pub forward_source_turn: Option<AgentTurnRef>,
    pub forward_source_generation: Option<u64>,
    pub author_source_turn: Option<AgentTurnRef>,
    pub author_source_generation: Option<u64>,
}
