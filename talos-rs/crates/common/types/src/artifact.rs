//! Public Session delivery contracts. Caller identity and origin are resolved by the host.
use crate::FileInfo;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "kind", rename_all = "camelCase")]
pub enum ArtifactTarget {
    Talos {
        #[serde(rename = "sessionId")]
        #[ts(rename = "sessionId")]
        session_id: String,
    },
    Acp {
        #[serde(rename = "nativeSessionId")]
        #[ts(rename = "nativeSessionId")]
        native_session_id: String,
        #[serde(
            rename = "providerId",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        #[ts(rename = "providerId", optional)]
        provider_id: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct ArtifactPublishRequest {
    pub target: ArtifactTarget,
    pub client_request_id: String,
    pub filename: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub delivery_group: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum ArtifactPublishStatus {
    Published,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct ArtifactPublishResponse {
    pub status: ArtifactPublishStatus,
    pub client_request_id: String,
    pub session_id: String,
    pub artifact_id: String,
    pub revision: u32,
    pub file_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct ArtifactListRequest {
    /// Resolve publication details for one registered file under normal list permissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub without_project: bool,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct ArtifactListResponse {
    pub data: Vec<ArtifactInfo>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum ArtifactStatus {
    Saved,
    Deleted,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum ArtifactProducer {
    SessionPublish,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum ArtifactProjectState {
    Linked,
    None,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct ArtifactInfo {
    pub status: ArtifactStatus,
    pub artifact_id: String,
    pub revision: u32,
    pub file: Option<FileInfo>,
    pub title: Option<String>,
    pub producer: ArtifactProducer,
    #[ts(type = "number")]
    pub created_at: i64,
    pub origin: ArtifactOrigin,
    pub project_state: ArtifactProjectState,
    pub occurrence: Option<ArtifactOccurrence>,
    pub media: Vec<ArtifactMedia>,
    pub notice: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct ArtifactMedia {
    pub name: String,
    pub file_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct ArtifactOrigin {
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    #[ts(type = "number | null")]
    pub generation: Option<u64>,
    pub turn_id: Option<String>,
    pub agent_id: Option<String>,
    pub tool_call_id: Option<String>,
    pub work_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct ArtifactOccurrence {
    pub session_id: String,
    #[ts(type = "number")]
    pub generation: u64,
    pub turn_id: Option<String>,
}
