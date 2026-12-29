use talos_config::AgentProviderConfig;
use talos_types::AgentDefinitionInfo;

/// Resolved Agent definition used to build an AgentHarness.
#[derive(Debug, Clone)]
pub struct AgentDefinition {
    /// Stable Agent identity used by instance harness routing.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Whether new Sessions may select this definition.
    pub enabled: bool,
    /// Human-readable description for management surfaces.
    pub description: String,
    pub conversation_session_id: Option<String>,
    /// Durable definition revision.
    pub revision: u64,
    /// Complete workspace layout selected at definition creation.
    pub workspace_scope: talos_config::AgentWorkspaceScope,
    /// Typed Provider configuration selected for this Agent.
    pub provider: AgentProviderConfig,
}

impl AgentDefinition {
    pub fn provider_kind(&self) -> talos_types::AgentProviderKind {
        match self.provider {
            AgentProviderConfig::Kernel { .. } => talos_types::AgentProviderKind::Kernel,
            AgentProviderConfig::Codex { .. } => talos_types::AgentProviderKind::Codex,
            AgentProviderConfig::Antigravity { .. } => talos_types::AgentProviderKind::Antigravity,
            AgentProviderConfig::Claude { .. } => talos_types::AgentProviderKind::Claude,
            AgentProviderConfig::Pi { .. } => talos_types::AgentProviderKind::Pi,
        }
    }

    pub fn info(&self, provider_available: bool) -> AgentDefinitionInfo {
        AgentDefinitionInfo {
            system: matches!(self.id.as_str(), "default" | "system"),
            agent_id: self.id.clone(),
            conversation_session_id: self.conversation_session_id.clone(),
            name: self.name.clone(),
            enabled: self.enabled,
            description: self.description.clone(),
            provider_kind: self.provider_kind(),
            provider_available,
            definition_revision: self.revision,
        }
    }
}
