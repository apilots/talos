//! Native Worker protocol data structures shared across service, store, and worker boundaries.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPresentation {
    pub shape: String,
    pub color: String,
    pub file_id: String,
    pub model_selection: Option<talos_types::ModelSelection>,
    pub revision: u64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPresentationRequest {
    pub agent_id: String,
    pub change: Option<AgentPresentation>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPresentationResult {
    pub value: Option<AgentPresentation>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogBinding {
    pub agent_id: String,
    pub conversation_session_id: Option<String>,
    pub created_at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogQuery {
    pub bindings: Vec<CatalogBinding>,
    pub search: String,
    pub limit: u32,
    pub after_activity: Option<u64>,
    pub after_agent: String,
    pub node_order: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub definition: Option<crate::AgentDefinitionObservation>,
    pub presentation: Option<AgentPresentation>,
    pub activity: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogPage {
    pub entries: Vec<CatalogEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<talos_types::ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<talos_types::UserPermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<talos_types::talos::TalosSessionEnvironment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatistics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<talos_types::TokenUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<talos_types::ContextUsage>,
    #[serde(default)]
    pub message_count: u64,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub last_activity: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDisplayRequest {
    pub session_id: String,
    pub agent_id: String,
    pub generation: Option<u64>,
    pub initial_title: String,
    pub pinned: Option<bool>,
    pub settings: Option<SessionSettings>,
    pub expected_settings: Option<SessionSettings>,
    pub initial_statistics: Option<SessionStatistics>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDisplay {
    pub title: String,
    pub pinned: bool,
    pub settings: Option<SessionSettings>,
    pub statistics: Option<SessionStatistics>,
    pub has_active_turn: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListKey {
    pub session_id: String,
    pub agent_id: String,
    pub baseline: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDisplayQuery {
    pub bindings: Vec<SessionListKey>,
    pub after_activity: u64,
    pub after_id: String,
    pub limit: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDisplayRow {
    pub session_id: String,
    pub display: Option<SessionDisplay>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDisplayPage {
    pub rows: Vec<SessionDisplayRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectListQuery {
    pub ids: Vec<String>,
    pub interrupted_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDetails {
    pub project_id: String,
    pub name: String,
    pub directory: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDetailsList {
    pub projects: Vec<ProjectDetails>,
    pub fenced_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectKey {
    pub project_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRename {
    pub project_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEntry {
    pub event_seq: i64,
    pub persisted_at: i64,
    pub worker_offset: Option<i64>,
    pub notice_json: Option<String>,
    pub turn_id: String,
    pub sequence: Option<u64>,
    pub terminal: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEffect {
    pub turn_id: String,
    pub offset: i64,
    pub occurred_at: i64,
    pub completed: bool,
    pub missing_registration: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTimelineRequest {
    pub session_id: String,
    pub agent_id: String,
    pub generation: u64,
    pub after: Option<i64>,
    pub through: Option<i64>,
    pub limit: Option<u32>,
    pub descending: bool,
    pub terminals_only: bool,
    pub turn_id: Option<String>,
    pub sequence: Option<u64>,
    pub notice_json: Option<String>,
    pub notice_key: Option<String>,
    pub latest: bool,
    pub active: bool,
    pub notices_only: bool,
    pub unadmitted_only: bool,
    pub turn_ids: Vec<String>,
    pub after_worker_offset: Option<i64>,
    pub through_worker_offset: Option<i64>,
    pub high_water: Option<i64>,
    pub delivery: bool,
    pub acknowledge_offset: Option<i64>,
    pub settled_offset: Option<i64>,
    pub pending_effects: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTimeline {
    pub positions: Vec<TimelineEntry>,
    pub active_json: Option<String>,
    pub inserted: bool,
    pub previous_offset: Option<i64>,
    pub generation: u64,
    pub delivered_offset: i64,
    pub pending: Vec<PendingEffect>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReplayRequest {
    pub session_id: String,
    pub agent_id: String,
    pub key: String,
    pub request_hash: String,
    pub turn_input: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReplay {
    pub request_id: String,
    pub turn_id: String,
    pub message_id: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerProfileRetentionRequest {
    pub completed_before_ms: i64,
    pub batch_size: u32,
    pub max_batches: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerProfileRetentionResponse {
    pub deleted: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerProfileRequest {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerProfileResponse {
    pub profile_json: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffBatch {
    pub receipt: String,
    pub kind: String,
    pub resource_id: String,
    pub payload: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffReceipt {
    pub receipt: String,
}
