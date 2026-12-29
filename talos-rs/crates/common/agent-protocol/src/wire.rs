//! Native execution protocol data structures shared across service, store, and runtime boundaries.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPresentation {
    pub shape: String,
    pub color: String,
    #[serde(default)]
    pub material: Option<String>,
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
