use super::ToolRegistry;
use crate::{
    mcp::McpConnectionManager,
    spec::{ToolCatalog, ToolSource},
};
use std::sync::Arc;
use talos_llm_provider::ToolDefinition;

impl ToolRegistry {
    fn tool_priority(name: &str) -> usize {
        match name {
            "Grep" => 0,
            "Read" => 1,
            "Glob" => 2,
            "Bash" => 3,
            _ => 100,
        }
    }

    /// Attach the MCP capability owner; its current directory is read on demand.
    pub fn register_mcp_server(&self, manager: Arc<McpConnectionManager>) {
        self.mcp_manager.set(manager);
    }

    /// Keep the registered collaboration handler and policy, without exposing any
    /// other handler, plugin or deferred tool to a Side invocation.
    pub fn parent_report_only(&self, control: Arc<dyn crate::AgentControl>) -> Self {
        let restricted =
            Self::new_with_policy_and_sandbox(self.get_policy().clone(), self.sandbox.clone());
        let name = "send_message";
        if let (Some(spec), Some(handler)) = (self.specs.get(name), self.handlers.get(name)) {
            if spec.source == ToolSource::Collaboration && self.get_policy().is_allowed(name) {
                let mut spec = spec.clone();
                spec.definition.description = r#"Send only the user's requested decision to the running main chat with target {"type":"parent"}. Ask before sending a suggestion of your own."#.into();
                restricted.register_handler(name, spec, handler.clone());
                restricted.set_agent_control(control);
            }
        }
        restricted
    }

    pub fn tool_catalog(&self) -> ToolCatalog {
        self.build_catalog(false)
    }

    // Dispatch and local policy checks only need the static tool metadata.
    pub(super) fn build_catalog(&self, for_model: bool) -> ToolCatalog {
        let mut specs = self
            .specs
            .iter()
            .map(|entry| entry.value().clone())
            .collect::<Vec<_>>();
        if let (true, Some(models), Some(spawn)) = (
            for_model,
            &self.subagent_models,
            specs.iter_mut().find(|spec| {
                spec.source == ToolSource::Collaboration && spec.definition.name == "spawn_agent"
            }),
        ) {
            crate::tools::subagent::describe_models(&mut spawn.definition.description, models());
        }
        if let Some(manager) = self.mcp_manager.get() {
            specs.extend(manager.all_tool_specs());
        }
        specs.sort_by(|left, right| {
            let left_key = (
                Self::tool_priority(left.definition.name.as_str()),
                left.definition.name.as_str(),
            );
            let right_key = (
                Self::tool_priority(right.definition.name.as_str()),
                right.definition.name.as_str(),
            );
            left_key.cmp(&right_key)
        });
        specs.dedup_by(|left, right| left.definition.name == right.definition.name);
        ToolCatalog::new(specs)
    }

    /// Get a list of available tool names.
    pub fn list_tool_names(&self) -> Vec<String> {
        self.tool_catalog()
            .specs()
            .iter()
            .map(|spec| spec.definition.name.clone())
            .collect()
    }

    /// Get a list of available tool names that are allowed by policy.
    pub fn list_allowed_tool_names(&self) -> Vec<String> {
        self.tool_catalog()
            .specs()
            .iter()
            .filter(|spec| {
                Self::is_static_policy_exempt(spec)
                    || self.policy_checker.policy.is_allowed(&spec.definition.name)
            })
            .map(|spec| spec.definition.name.clone())
            .collect()
    }

    /// Check if a tool is available and allowed by policy.
    pub fn is_tool_available(&self, name: &str) -> bool {
        self.tool_catalog()
            .find(name)
            .map(|spec| {
                Self::is_static_policy_exempt(spec)
                    || self.policy_checker.policy.is_allowed(&spec.definition.name)
            })
            .unwrap_or(false)
    }

    /// Return all registered tools as model-friendly definitions.
    pub fn get_tool_definitions(&self) -> Vec<ToolDefinition> {
        self.build_catalog(true).model_definitions()
    }

    pub fn tool_supports_parallel(&self, name: &str, workspace_roots: &[&std::path::Path]) -> bool {
        let catalog = self.tool_catalog();
        catalog.supports_parallel(name)
            && !(self.tool_environment.ripgrep_recovery().is_some()
                && catalog.find(name).is_some_and(|spec| {
                    spec.source == ToolSource::Local && spec.internal_name == "grep"
                })
                && self
                    .tool_environment
                    .search_path(workspace_roots)
                    .resolve("rg")
                    .is_none())
    }

    pub fn tool_is_mutating(&self, name: &str) -> bool {
        self.tool_catalog()
            .find(name)
            .map(|spec| !spec.behavior_flags.read_only)
            .unwrap_or(true)
    }
}
