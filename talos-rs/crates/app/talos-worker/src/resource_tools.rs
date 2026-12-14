//! Invocation-local product capabilities over the existing node tool registry.
use std::sync::Arc;
use talos_tools::{
    AgentControl, RegisteredToolSpec, SwarmControl, SwarmToolRole, TalosToolErrorKind, ToolContext,
    ToolDefinitionProvider, ToolDispatchFailure, ToolDispatchOutcome, ToolDispatchResult,
    ToolExecutorPort, ToolImageStore, ToolInvocation, ToolRegistry, ToolSelection,
    ToolSelectionRequest,
};

pub(crate) struct ResourceTools {
    pub registry: Arc<ToolRegistry>,
    pub images: Arc<dyn ToolImageStore>,
    pub control: Option<Arc<dyn AgentControl>>,
    pub automation: Option<Arc<dyn talos_tools::AutomationControl>>,
    pub swarm: Option<Arc<dyn SwarmControl>>,
    pub swarm_role: SwarmToolRole,
}

impl talos_types::tool_prompt::ToolPromptProvider for ResourceTools {
    fn prompt_tools(
        &self,
        request: &ToolSelectionRequest,
    ) -> talos_types::tool_prompt::ToolPromptCatalog {
        let mut catalog = self.registry.prompt_tools(request);
        catalog
            .active
            .retain(|entry| self.swarm_role.allows_tool(&entry.name));
        catalog
            .deferred
            .retain(|entry| self.swarm_role.allows_tool(&entry.name));
        catalog
    }
}

impl ToolDefinitionProvider for ResourceTools {
    fn get_tool_definitions(&self) -> Vec<talos_llm_provider::ToolDefinition> {
        self.registry
            .get_tool_definitions()
            .into_iter()
            .filter(|definition| self.swarm_role.allows_tool(&definition.name))
            .collect()
    }

    fn get_tool_selection(&self, request: &ToolSelectionRequest) -> ToolSelection {
        let selection = self.registry.get_tool_selection(request);
        let filter = |specs: &[RegisteredToolSpec]| {
            specs
                .iter()
                .filter(|spec| self.swarm_role.allows_tool(&spec.definition.name))
                .cloned()
                .collect::<Vec<_>>()
        };
        let deferred = filter(selection.deferred_specs());
        let mut active = filter(selection.active_specs());
        if deferred.is_empty() {
            active.retain(|spec| spec.definition.name != "ToolSearch");
        }
        ToolSelection::new(active, deferred, filter(selection.always_loaded_specs()))
    }
}

#[async_trait::async_trait]
impl ToolExecutorPort for ResourceTools {
    fn build_function_invocation(
        &self,
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> talos_error::TalosResult<ToolInvocation> {
        let invocation = self
            .registry
            .build_function_invocation(call_id, tool_name, arguments)?;
        if !self.swarm_role.allows_tool(&invocation.tool_name) {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ToolExecutionFailed,
                format!("Tool '{}' not found", invocation.tool_name),
            ));
        }
        Ok(invocation)
    }

    async fn execute_invocation_with_context(
        &self,
        invocation: ToolInvocation,
        context: ToolContext,
    ) -> ToolDispatchResult<ToolDispatchOutcome> {
        if !self.swarm_role.allows_tool(&invocation.tool_name) {
            return Err(ToolDispatchFailure::classified(
                talos_error::TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    format!(
                        "Tool '{}' is not permitted for this session's Swarm role.",
                        invocation.tool_name
                    ),
                ),
                TalosToolErrorKind::PermissionRejection,
                Some("swarm_role"),
            ));
        }
        self.registry
            .execute_invocation_with_context(invocation, context)
            .await
    }

    fn tool_supports_parallel(&self, name: &str, workspace_roots: &[&std::path::Path]) -> bool {
        self.registry.tool_supports_parallel(name, workspace_roots)
    }

    fn tool_is_mutating(&self, name: &str) -> bool {
        self.registry.tool_is_mutating(name)
    }

    fn image_store(&self) -> Option<Arc<dyn ToolImageStore>> {
        Some(self.images.clone())
    }

    fn build_context(
        &self,
        session_id: String,
        user_id: String,
        config: Option<Arc<talos_config::AgentKernelConfig>>,
    ) -> ToolContext {
        let context = self
            .registry
            .build_context(session_id, user_id, config)
            .with_image_store(self.images.clone());
        let filtered_catalog = context
            .tool_catalog_state()
            .list()
            .into_iter()
            .filter(|entry| self.swarm_role.allows_tool(&entry.public_name))
            .collect();
        let context = context.with_catalog_snapshot(filtered_catalog);
        let context = if let Some(control) = &self.control {
            context.with_agent_control(control.clone())
        } else {
            context
        };
        let context = if let Some(automation) = &self.automation {
            context.with_automation_control(automation.clone())
        } else {
            context
        };
        if let Some(swarm) = &self.swarm {
            context.with_swarm_control(swarm.clone())
        } else {
            context
        }
    }
}

#[cfg(test)]
#[path = "resource_tools_tests.rs"]
mod tests;
