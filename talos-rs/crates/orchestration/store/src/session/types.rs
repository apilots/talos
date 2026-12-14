use std::path::PathBuf;

pub use talos_types::SessionTreeIdentity;

use serde::{Deserialize, Serialize};
use talos_types::{
    talos::{SessionSourceProvider, SessionSourceType, TalosSessionEnvironment, TokenUsage},
    SessionConf, SessionKind, SessionUsage, DEFAULT_SESSION_TITLE,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionRecord {
    pub id: String,
    pub session_kind: SessionKind,
    pub agent_id: String,
    pub execution_node_id: String,
    pub tree_identity: SessionTreeIdentity,
    pub workspace_id: String,
    pub title: String,
    pub user_id: String,
    pub source_type: SessionSourceType,
    pub source_provider: SessionSourceProvider,
    pub channel_id: Option<String>,
    pub thread_id: Option<String>,
    pub environment: Option<TalosSessionEnvironment>,
    pub created_at: u64,
    pub last_activity: u64,
    pub message_count: u64,
    #[serde(default)]
    pub latest_turn_seq: u64,
    #[serde(default)]
    pub memory_processed_until_event_seq: u64,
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
    pub channel_id: Option<String>,
    pub provider: Option<String>,
    pub project_id: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub memory_pending_only: bool,
    pub after: Option<SessionPageCursor>,
}

impl SessionQuery {
    pub(crate) fn append_session_filters(&self, sql: &mut String, params: &mut Vec<String>) {
        let mut clauses = Vec::new();
        match &self.tree_scope {
            SessionTreeScope::Primary => clauses.push("NULLIF(parent_session_id, '') IS NULL"),
            SessionTreeScope::SubagentTree {
                tree_root_session_id,
            } => {
                clauses.push("tree_root_session_id = ?");
                params.push(tree_root_session_id.clone());
            }
            SessionTreeScope::All => {}
        }
        if self.worker_execution_only {
            clauses.push("execution_architecture = 'worker'");
        }
        for (clause, value) in [
            ("agent_id = ?", &self.agent_id),
            ("execution_node_id = ?", &self.execution_node_id),
            ("user_id = ?", &self.user_id),
            ("channel_id = ?", &self.channel_id),
            ("project_id = ?", &self.project_id),
        ] {
            if let Some(value) = value.as_deref() {
                clauses.push(clause);
                params.push(value.to_string());
            }
        }
        if self.memory_pending_only {
            clauses.push(
                "EXISTS (SELECT 1 FROM visible_agent_events AS event WHERE event.session_id = sessions.session_key AND json_extract(event.payload_json, '$.type') IN ('turnCompleted', 'turnFailed') AND event.event_seq > sessions.memory_processed_until_event_seq)",
            );
        }
        if let Some(after) = &self.after {
            clauses.push("(last_activity < ? OR (last_activity = ? AND session_key > ?))");
            params.push(after.last_activity.to_string());
            params.push(after.last_activity.to_string());
            params.push(after.session_id.clone());
        }
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
    }
}

/// Stable keyset cursor for the session list order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionPageCursor {
    pub last_activity: u64,
    pub session_id: String,
}

/// Represents current user-scoped Session counts for higher-level read models.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionSummary {
    pub session_count: u64,
    pub message_count: u64,
}

/// Store-owned columns changed by one update to an idle Session.
pub struct PatchSessionParams {
    pub session_id: String,
    pub change: SessionRecordPatch,
    pub last_activity: u64,
}

pub enum SessionRecordPatch {
    Settings {
        conf: SessionConf,
        current_directory: Option<PathBuf>,
        pinned: Option<bool>,
    },
    Pinned(bool),
}

/// Token delta accumulated into the latest persisted Session usage.
pub struct AccumulateSessionUsageParams {
    pub session_id: String,
    pub tokens: TokenUsage,
    pub last_activity: u64,
}
