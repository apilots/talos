use std::path::PathBuf;

use talos_types::talos::SessionSource;
use talos_types::{AgentProviderKind, ModelSelection, SessionConf};

/// Parameters for creating a Session from a resolved request context.
pub(crate) struct CreateSessionParams {
    pub session_id: Option<String>,
    pub source: SessionSource,
    pub user_id: String,
    pub provider_kind: AgentProviderKind,
    pub bound_agent_id: Option<String>,
    pub model_selection: Option<ModelSelection>,
    pub conf: Option<SessionConf>,
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub current_directory: Option<PathBuf>,
}

/// Result of applying a Session patch, indicating whether execution-visible
/// settings (`conf` or `current_directory`) changed.
#[derive(Debug)]
pub(crate) struct PatchedSession {
    pub record: talos_store::session::SessionRecord,
    pub settings_changed: bool,
}
