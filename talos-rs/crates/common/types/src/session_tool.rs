//! Worker-local Session discovery types consumed by the Kernel `session` Tool.
use crate::AgentCaller;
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
        project_id: Option<String>,
        #[serde(default)]
        cursor: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
    },
}

/// Trusted Worker-local list request constructed from live invocation context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionToolListRequest {
    pub caller: AgentCaller,
    pub max_output_bytes: usize,
    pub user_id: String,
    pub requested_project_id: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

/// Primary Session summary projected to the Kernel `session` Tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionToolListItem {
    pub session_id: String,
    pub has_active_turn: bool,
}

/// Paginated primary Session list response returned by the Kernel `session` Tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionToolListResult {
    pub data: Vec<SessionToolListItem>,
    pub next_cursor: Option<String>,
}
