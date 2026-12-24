//! Native execution protocol data structures shared across service, store, and runtime boundaries.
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
pub struct CatalogBinding {
    pub agent_id: String,
    pub conversation_session_id: Option<String>,
    pub created_at: u64,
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
pub struct TimelineEntry {
    pub event_seq: i64,
    pub persisted_at: i64,
    pub execution_event_offset: Option<i64>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTimelineRequest {
    pub session_id: String,
    pub provider_kind: talos_types::AgentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_agent_id: Option<String>,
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
    pub after_execution_event_offset: Option<i64>,
    pub through_execution_event_offset: Option<i64>,
    pub high_water: Option<i64>,
    pub delivery: bool,
    pub acknowledge_offset: Option<i64>,
    pub settled_offset: Option<i64>,
    pub pending_effects: bool,
}

impl Default for SessionTimelineRequest {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            provider_kind: talos_types::AgentProviderKind::Kernel,
            bound_agent_id: None,
            generation: 0,
            after: None,
            through: None,
            limit: None,
            descending: false,
            terminals_only: false,
            turn_id: None,
            sequence: None,
            notice_json: None,
            notice_key: None,
            latest: false,
            active: false,
            notices_only: false,
            unadmitted_only: false,
            turn_ids: Vec::new(),
            after_execution_event_offset: None,
            through_execution_event_offset: None,
            high_water: None,
            delivery: false,
            acknowledge_offset: None,
            settled_offset: None,
            pending_effects: false,
        }
    }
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReplayRequest {
    pub session_id: String,
    pub provider_kind: talos_types::AgentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_agent_id: Option<String>,
    pub key: String,
    pub request_hash: String,
    pub turn_input: bool,
}

impl Default for CommandReplayRequest {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            provider_kind: talos_types::AgentProviderKind::Kernel,
            bound_agent_id: None,
            key: String::new(),
            request_hash: String::new(),
            turn_input: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReplay {
    pub request_id: String,
    pub turn_id: String,
    pub message_id: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRetentionRequest {
    pub completed_before_ms: i64,
    pub batch_size: u32,
    pub max_batches: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRetentionResponse {
    pub deleted: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRequest {}
