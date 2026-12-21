use std::path::PathBuf;

pub use talos_types::SessionTreeIdentity;

use serde::{Deserialize, Serialize};
use talos_types::{
    talos::{SessionSourceProvider, SessionSourceType, TalosSessionEnvironment},
    SessionConf, SessionKind, SessionUsage, DEFAULT_SESSION_TITLE,
};

/// The complete Session data available to routing and authorization without Worker I/O.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionBinding {
    pub id: String,
    pub session_kind: SessionKind,
    pub agent_id: String,
    pub execution_node_id: String,
    pub tree_root_session_id: Option<String>,
    pub workspace_id: String,
    pub user_id: String,
    pub source_type: SessionSourceType,
    pub source_provider: SessionSourceProvider,
    pub created_at: u64,
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionRecord {
    pub id: String,
    pub session_kind: SessionKind,
    pub agent_id: String,
    pub execution_node_id: String,
    pub tree_root_session_id: Option<String>,
    pub workspace_id: String,
    pub title: String,
    pub user_id: String,
    pub source_type: SessionSourceType,
    pub source_provider: SessionSourceProvider,
    pub environment: Option<TalosSessionEnvironment>,
    pub created_at: u64,
    pub last_activity: u64,
    pub message_count: u64,
    #[serde(default)]
    pub latest_turn_seq: u64,
    #[serde(default)]
    pub usage: SessionUsage,
    #[serde(default)]
    pub conf: SessionConf,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub current_directory: Option<PathBuf>,
    #[serde(default)]
    pub pinned: bool,
}

impl SessionRecord {
    pub fn has_real_title(&self) -> bool {
        let normalized = self.title.trim();
        !normalized.is_empty() && normalized != DEFAULT_SESSION_TITLE
    }
}

/// Selects the persisted Session tree relation for one Store query.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum SessionTreeScope {
    Primary,
    SubagentTree {
        tree_root_session_id: String,
    },
    #[default]
    All,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionQuery {
    pub agent_id: Option<String>,
    pub worker_execution_only: bool,
    pub execution_node_id: Option<String>,
    pub tree_scope: SessionTreeScope,
    pub user_id: Option<String>,
    pub provider: Option<String>,
    pub project_id: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub after: Option<SessionPageCursor>,
}

/// Creation time for binding scans, Worker activity time for display pages.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionPageCursor {
    pub timestamp: u64,
    pub session_id: String,
}
