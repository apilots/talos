//! Personal Agent management contracts. Executable definitions remain Worker-owned.
//!
//! Callers must authorize the exact Computer. Agent identifiers are immutable and retained
//! across retries. Definition writes commit at the Worker before optional metadata writes;
//! their revisions and failures remain independent. Provider changes require a new Agent.
//! Store observations grant no execution or file permissions. Image avatars reference the
//! owning product's authorized FileService identity; they never carry paths or image bytes.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentRef {
    pub node_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum AgentProviderKind {
    Kernel,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum AgentAvatarShape {
    Orbit,
    Clover,
    Kite,
    Hex,
    Capsule,
    Pebble,
    Arch,
    Petal,
    Frame,
    Wedge,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum AgentAvatarColor {
    Ink,
    Sand,
    Orange,
    Coral,
    Red,
    Pink,
    Lilac,
    Blue,
    Cyan,
    Mint,
    Olive,
    Slate,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentAvatar {
    Preset {
        shape: AgentAvatarShape,
        color: AgentAvatarColor,
    },
    Image {
        #[serde(rename = "fileId")]
        #[ts(rename = "fileId")]
        file_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentDefinitionInfo {
    pub conversation_session_id: Option<String>,
    pub agent_id: String,
    pub name: String,
    pub enabled: bool,
    pub description: String,
    pub instructions: String,
    pub provider_kind: AgentProviderKind,
    #[ts(type = "number")]
    pub definition_revision: u64,
    pub system: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentMetadata {
    pub agent_ref: AgentRef,
    pub avatar: AgentAvatar,
    #[serde(default)]
    pub model_selection: Option<crate::ModelSelection>,
    #[ts(type = "number")]
    pub metadata_revision: u64,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Authorized directory preview of the fixed conversation; lastActivityAt uses Unix seconds.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentActivity {
    pub preview: String,
    #[ts(type = "number")]
    pub last_activity_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentSummary {
    pub activity: Option<AgentActivity>,
    pub conversation_session_id: Option<String>,
    pub agent_ref: AgentRef,
    pub name: String,
    pub enabled: bool,
    pub provider_kind: AgentProviderKind,
    #[ts(type = "number")]
    pub definition_revision: u64,
    pub system: bool,
    pub metadata: Option<AgentMetadata>,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct PersonalAgentInfo {
    pub summary: AgentSummary,
    pub definition: AgentDefinitionInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentListRequest {
    /// Exact Agent lookup requires its Computer identity.
    #[ts(optional = nullable)]
    pub agent_id: Option<String>,
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
    #[ts(optional = nullable)]
    pub query: Option<String>,
    #[ts(optional = nullable)]
    pub cursor: Option<String>,
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentListResponse {
    pub data: Vec<AgentSummary>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentReadRequest {
    pub agent_ref: AgentRef,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentCreateRequest {
    pub agent_ref: AgentRef,
    pub name: String,
    pub enabled: bool,
    pub description: String,
    pub instructions: String,
    pub provider_kind: AgentProviderKind,
    pub avatar: AgentAvatar,
    #[serde(default)]
    pub model_selection: Option<crate::ModelSelection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentUpdateRequest {
    pub agent_ref: AgentRef,
    #[ts(type = "number")]
    pub expected_definition_revision: u64,
    pub name: String,
    pub enabled: bool,
    pub description: String,
    pub instructions: String,
    pub avatar: AgentAvatar,
    #[serde(default)]
    pub model_selection: Option<crate::ModelSelection>,
    #[ts(type = "number | null", optional = nullable)]
    pub expected_metadata_revision: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentDeleteRequest {
    pub agent_ref: AgentRef,
    #[ts(type = "number")]
    pub expected_definition_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentDeleteResponse {
    pub agent_ref: AgentRef,
    pub error: Option<talos_error::ApiError>,
}

/// Worker availability to create an execution route.
/// This does not verify authentication, model entitlement, or remaining quota.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentProviderInfo {
    pub kind: AgentProviderKind,
    pub name: String,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentProviderCatalog {
    pub data: Vec<AgentProviderInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentProvidersRequest {
    pub node_id: String,
}

/// Definition persistence has succeeded; metadata may be retried using the same Agent identity.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentSaveResponse {
    pub agent: PersonalAgentInfo,
    /// An incomplete coordinated write retains the committed identity for safe retry.
    pub error: Option<talos_error::ApiError>,
}
