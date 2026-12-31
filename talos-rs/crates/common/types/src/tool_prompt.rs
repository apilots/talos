use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolSelectionPhase {
    Planning,
    #[default]
    Execution,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ToolSelectionRequest {
    pub phase: ToolSelectionPhase,
    pub planner_mode: Option<String>,
    pub user_input: Option<String>,
    pub session_id: Option<String>,
}

impl ToolSelectionRequest {
    pub fn with_user_input(mut self, user_input: impl Into<String>) -> Self {
        self.user_input = Some(user_input.into());
        self
    }

    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPromptEntry {
    pub name: String,
    pub description: String,
}

pub struct ToolPromptCatalog {
    pub active: Vec<ToolPromptEntry>,
    pub deferred: Vec<ToolPromptEntry>,
}

pub trait ToolPromptProvider: Send + Sync {
    fn prompt_tools(&self, request: &ToolSelectionRequest) -> ToolPromptCatalog;

    fn tool_selection_input(&self, input: &str) -> String {
        input.to_owned()
    }
}
