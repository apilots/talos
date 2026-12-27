use std::path::PathBuf;

use talos_config::EffectiveWorkspace;
use talos_types::{
    talos::TalosSessionEnvironment, AgentProviderKind, AgentTurnRef, ModelInfo, ModelSelection,
    SessionKind, UserPermissionMode,
};

/// Immutable Session binding used to acquire one in-process Agent Session.
///
/// Service derives this value from the product Session and Workspace owners.
/// It is not a persistence Record, product Session aggregate, or Provider-native
/// session identifier.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentSessionContext {
    #[serde(default)]
    pub session_kind: SessionKind,
    pub provider_kind: AgentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_agent_id: Option<String>,
    pub session_id: String,
    pub workspace: EffectiveWorkspace,
    /// Execution-bound definition, persisted with the first admitted Session.
    /// Absent for ordinary Provider Sessions.
    pub definition: Option<talos_types::AgentDefinitionInfo>,
}

impl AgentSessionContext {
    /// Carry the authorized identity between product and execution runtime. Only execution
    /// ingress can resolve a local path. Journal reads need no active definition.
    pub fn from_saved_ids(
        session_kind: SessionKind,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<String>,
        session_id: String,
        workspace_id: String,
        user_id: String,
    ) -> Self {
        Self {
            session_kind,
            provider_kind,
            bound_agent_id,
            session_id,
            workspace: EffectiveWorkspace {
                workspace_id,
                user_id,
                root: PathBuf::new(),
            },
            definition: None,
        }
    }
}

/// Service supplies the saved binding and policy. The execution runtime resolves the
/// Workspace and model before recording an admission or entering a Provider.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AgentContext {
    pub tree_identity: talos_types::SessionTreeIdentity,
    /// Caller causal hint. The execution runtime supplies its authoritative local cursor to execution.
    pub history_cursor: Option<talos_types::SessionHistoryCursor>,
    pub session: AgentSessionContext,
    pub turn_id: String,
    pub project_id: Option<String>,
    pub working_directory: Option<PathBuf>,
    pub environment: Option<TalosSessionEnvironment>,
    /// Only configured LLMs have Talos-owned context and pricing metadata.
    pub model: Option<ModelInfo>,
    pub model_selection: ModelSelection,
    /// Explicit Session override. The executing Provider owns its default.
    pub permission_mode: Option<UserPermissionMode>,
}

impl AgentContext {
    pub fn configured_model(&self) -> talos_error::TalosResult<&ModelInfo> {
        self.model.as_ref().ok_or_else(|| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::ProviderUnavailable,
                "A configured language model is required",
            )
        })
    }

    /// Derive the single canonical Turn identity from the nested Context.
    pub fn identity(&self) -> AgentTurnRef {
        AgentTurnRef::new(&self.session.session_id, &self.turn_id)
    }
}
