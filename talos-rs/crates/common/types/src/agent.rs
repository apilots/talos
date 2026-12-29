//! Agent management contracts. Executable definitions remain execution-owned.
//!
//! Callers must authorize the exact Computer. Agent identifiers are immutable and retained
//! across retries. Definition writes commit at the execution host before optional metadata writes;
//! their revisions and failures remain independent. Provider changes require a new Agent.
//! Store observations grant no execution or file permissions. Image avatars reference the
//! owning product's authorized FileService identity; they never carry paths or image bytes.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
pub use talos_config::AgentProviderKind;
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentRef {
    pub node_id: String,
    pub agent_id: String,
}

/// Default launch prerequisites on the selected Computer. Never expose host paths.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum AgentProviderUnavailableReason {
    NotBundled,
    MissingCli,
    MissingNode,
    MissingNpm,
    MissingAdapter,
}

/// Provider execution support on the selected Computer, independent of account state.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentProviderAvailability {
    pub provider_kind: AgentProviderKind,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unavailable_reason: Option<AgentProviderUnavailableReason>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentProviderListResponse {
    pub data: Vec<AgentProviderAvailability>,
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
    Ghost,
    Cloud,
    Octo,
    Star,
    Screen,
    Pentagon,
    Drop,
    Triangle,
    Soft,
    Heart,
    TalosCat,
    TalosClassic,
    ForestCourier,
    SkyPilot,
    LightKeeper,
    PotSprout,
    LuckyCat,
    TrailTanuki,
    LionDance,
    RedPanda,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum AgentAvatarMaterial {
    Flat,
    Plush,
    Sticker,
    Matrix,
    Jelly,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        material: Option<AgentAvatarMaterial>,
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
    pub provider_kind: AgentProviderKind,
    /// Live Computer fact. Admitted Session snapshots already had an executable Provider.
    #[serde(skip, default = "default_true")]
    #[ts(skip)]
    pub provider_available: bool,
    #[ts(type = "number")]
    pub definition_revision: u64,
    pub system: bool,
}

fn default_true() -> bool {
    true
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

/// Authorized directory activity of the fixed conversation; lastActivityAt uses Unix seconds.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentActivity {
    #[ts(type = "number")]
    pub last_activity_at: i64,
}

/// A public handoff contains no execution text or peer history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentDelegation {
    pub id: String,
    pub request_id: String,
    pub agent_id: String,
    pub queued: bool,
    /// Original responders only while a delegated Work is waiting for user input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub waiting_session_ids: Option<Vec<String>>,
}

/// A message intentionally shared between peers. Internal decisions stay private.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct AgentExchangeMessage {
    pub sender: String,
    pub recipient: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum AgentRole {
    Leader,
    Member,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentTeam {
    pub team_id: String,
    pub node_id: String,
    pub name: String,
    pub is_default: bool,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub team_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub role: Option<AgentRole>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub inherited_session_ids: Option<Vec<String>>,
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
    #[serde(default)]
    #[ts(optional = nullable)]
    pub team_id: Option<String>,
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
    pub provider_kind: AgentProviderKind,
    pub avatar: AgentAvatar,
    #[serde(default)]
    pub model_selection: Option<crate::ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub team_id: Option<String>,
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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentTeamListRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentTeamListResponse {
    pub data: Vec<AgentTeam>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentTeamCreateRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub team_id: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentNewSuccessorSpec {
    pub agent_id: String,
    pub name: String,
    pub enabled: bool,
    pub description: String,
    pub provider_kind: AgentProviderKind,
    pub avatar: AgentAvatar,
    #[serde(default)]
    pub model_selection: Option<crate::ModelSelection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentMergeRequest {
    pub agent_ref: AgentRef,
    pub confirm: bool,
    #[ts(type = "number")]
    pub expected_metadata_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub successor_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional = nullable)]
    pub expected_successor_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub new_successor: Option<AgentNewSuccessorSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentMergeResponse {
    pub source_agent_id: String,
    pub target_agent_id: String,
    pub leader_agent_id: String,
    pub history_session_ids: Vec<String>,
    pub work_count: u32,
    pub routine_count: u32,
    pub conflicts: Vec<String>,
    pub committed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentLeaderHandoffRequest {
    pub agent_ref: AgentRef,
    #[ts(type = "number")]
    pub expected_leader_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub successor_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional = nullable)]
    pub expected_successor_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub new_successor: Option<AgentNewSuccessorSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentLeaderHandoffResponse {
    pub team_id: String,
    pub previous_leader: AgentSummary,
    pub new_leader: AgentSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentMoveTeamRequest {
    pub agent_ref: AgentRef,
    #[ts(type = "number")]
    pub expected_metadata_revision: u64,
    pub target_team_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub successor_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional = nullable)]
    pub expected_successor_revision: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentMoveTeamResponse {
    pub agent: AgentSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub new_source_leader: Option<AgentSummary>,
}

/// Authenticated user request to send a text message to an Agent's fixed Primary conversation.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct AgentSendRequest {
    pub agent_ref: AgentRef,
    pub client_request_id: String,
    pub text: String,
}
