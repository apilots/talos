use std::collections::HashSet;

use talos_config::{AgentConfig, AgentDefinitionConfig, AgentProviderConfig};
use talos_error::{TalosError, TalosResult};
use talos_types::AgentDefinitionInfo;

/// Resolved Agent definition used to build an AgentHarness.
///
/// This is the Harness domain object produced from configuration. It must not
/// carry store records, Gateway DTOs, or concrete Provider clients.
#[derive(Debug, Clone)]
pub struct AgentDefinition {
    /// Stable Agent identity used by Coordinator routing.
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

/// Loads AgentDefinition values from product configuration.
///
/// The loader owns config-to-domain validation only. It does not instantiate
/// Provider implementations, register Agents, or read stores.
pub struct AgentDefinitionLoader;

impl AgentDefinitionLoader {
    /// Load explicit definitions or synthesize the default Kernel Agent.
    pub fn load(config: &AgentConfig) -> TalosResult<Vec<AgentDefinition>> {
        let mut seen_ids = HashSet::new();
        let mut definitions = config
            .agents
            .iter()
            .map(|definition| {
                let definition = definition_from_config(config, definition)?;
                if !seen_ids.insert(definition.id.clone()) {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        format!("duplicate agent definition id: {}", definition.id),
                    ));
                }
                Ok(definition)
            })
            .collect::<TalosResult<Vec<_>>>()?;
        // Managed bots coexist with the ordinary route. Static lists own their routes.
        if !seen_ids.contains("default")
            && definitions.iter().all(|definition| {
                definition.workspace_scope == talos_config::AgentWorkspaceScope::Agent
                    && definition.conversation_session_id.is_some()
            })
        {
            definitions.insert(0, synthesized_default_definition(config));
        }
        Ok(definitions)
    }
}

fn synthesized_default_definition(config: &AgentConfig) -> AgentDefinition {
    AgentDefinition {
        id: "default".to_string(),
        name: config.name.clone(),
        enabled: true,
        description: "Default AI assistant".to_string(),
        conversation_session_id: None,
        revision: 1,
        workspace_scope: talos_config::AgentWorkspaceScope::User,
        provider: AgentProviderConfig::Kernel {
            kernel: Box::new(config.kernel.clone()),
        },
    }
}

fn definition_from_config(
    config: &AgentConfig,
    definition: &AgentDefinitionConfig,
) -> TalosResult<AgentDefinition> {
    let id = definition.id.trim();
    if id.is_empty() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "agent definition id cannot be empty".to_string(),
        ));
    }
    if talos_config::AgentProviderKind::is_session_agent_id(id) {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Agent definition id is reserved for ordinary Session routing.",
        ));
    }
    if definition.workspace_scope == talos_config::AgentWorkspaceScope::Agent {
        talos_config::validate_agent_id(&definition.id)?;
    }
    let provider = definition
        .provider
        .clone()
        .unwrap_or_else(|| AgentProviderConfig::Kernel {
            kernel: Box::new(config.kernel.clone()),
        });

    Ok(AgentDefinition {
        id: id.to_string(),
        name: non_empty_or(&definition.name, id),
        enabled: definition.enabled,
        description: definition.description.clone().unwrap_or_default(),
        provider,
        conversation_session_id: definition.conversation_session_id.clone(),
        revision: definition.content_revision()?,
        workspace_scope: definition.workspace_scope,
    })
}

fn non_empty_or(value: &str, fallback: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        fallback.to_string()
    } else {
        value.to_string()
    }
}

#[cfg(test)]
#[path = "definition_tests.rs"]
mod tests;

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
            system: matches!(self.id.as_str(), "default" | "system")
                || talos_config::AgentProviderKind::is_session_agent_id(&self.id),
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
