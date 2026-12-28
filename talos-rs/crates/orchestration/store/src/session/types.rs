use std::path::PathBuf;

pub use talos_types::SessionTreeIdentity;

use serde::{Deserialize, Serialize};
use talos_types::{
    talos::{SessionSourceProvider, SessionSourceType, TalosSessionEnvironment},
    AgentProviderKind, SessionConf, SessionKind, SessionUsage,
};

/// The complete Session data available to routing and authorization without runtime I/O.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionBinding {
    pub id: String,
    pub session_kind: SessionKind,
    pub provider_kind: AgentProviderKind,
    pub bound_agent_id: Option<String>,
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
    pub provider_kind: AgentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_agent_id: Option<String>,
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
    pub fn binding(&self) -> SessionBinding {
        SessionBinding {
            id: self.id.clone(),
            session_kind: self.session_kind,
            provider_kind: self.provider_kind,
            bound_agent_id: self.bound_agent_id.clone(),
            tree_root_session_id: self.tree_root_session_id.clone(),
            workspace_id: self.workspace_id.clone(),
            user_id: self.user_id.clone(),
            source_type: self.source_type.clone(),
            source_provider: self.source_provider.clone(),
            created_at: self.created_at,
            project_id: self.project_id.clone(),
        }
    }
}

/// Selects the persisted Session tree relation for one Store query.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum SessionTreeScope {
    Primary,
    /// Current and inherited Work roots for one owner.
    Work,
    SubagentTree {
        tree_root_session_id: String,
    },
    #[default]
    All,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionQuery {
    pub pinned: Option<bool>,
    #[serde(default)]
    pub without_project: bool,
    pub provider_kind: Option<AgentProviderKind>,
    pub bound_agent_id: Option<String>,
    pub exclude_read_only: bool,
    pub tree_scope: SessionTreeScope,
    pub user_id: Option<String>,
    pub provider: Option<String>,
    pub project_id: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub after: Option<SessionPageCursor>,
}

/// Creation time for binding scans, execution activity time for display pages.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionPageCursor {
    pub timestamp: u64,
    pub session_id: String,
}
