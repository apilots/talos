//! Per-invocation Kernel tool policy for Side discussions.

use std::sync::{Arc, LazyLock};

use serde_json::Value;
use talos_config::AgentKernelConfig;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::ToolDefinition;
use talos_tools::{
    scope_send_message_definition_to_parent, TalosToolErrorKind, ToolContext,
    ToolDefinitionProvider, ToolDispatchFailure, ToolDispatchOutcome, ToolDispatchResult,
    ToolExecutorPort, ToolImageStore, ToolInvocation, ToolPolicy, ToolSelection,
    SIDE_SEND_MESSAGE_DESCRIPTION,
};
use talos_types::tool_prompt::{ToolPromptCatalog, ToolPromptProvider, ToolSelectionRequest};

const GATE_SOURCE_SIDE_POLICY: &str = "side_session_policy";

const SIDE_DENIED_TOOLS: &[&str] = &[
    "spawn_agent",
    "followup_task",
    "list_agents",
    "interrupt_agent",
    "wait_agent",
    "automation",
    "session",
];

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SideInputEnvelope {
    side_user_message: String,
}

static SIDE_TOOL_POLICY: LazyLock<ToolPolicy> =
    LazyLock::new(|| ToolPolicy::deny_list(SIDE_DENIED_TOOLS.to_vec()));

fn retain_named(name: &str, description: &mut String) -> bool {
    if !SIDE_TOOL_POLICY.is_allowed(name) {
        return false;
    }
    if name == "send_message" {
        *description = SIDE_SEND_MESSAGE_DESCRIPTION.to_string();
    }
    true
}

fn retain_definition(definition: &mut ToolDefinition) -> bool {
    if !SIDE_TOOL_POLICY.is_allowed(&definition.name) {
        return false;
    }
    scope_send_message_definition_to_parent(definition);
    true
}

/// Invocation-scoped tool wrapper that hides and denies delegation, automation,
/// and cross-session tools in Side discussions without mutating the shared
/// `ToolRegistry`.
pub(crate) struct SideScopedTools {
    inner: Arc<dyn ToolExecutorPort>,
}

impl SideScopedTools {
    pub(crate) fn new(inner: Arc<dyn ToolExecutorPort>) -> Self {
        Self { inner }
    }
}

impl ToolPromptProvider for SideScopedTools {
    fn prompt_tools(&self, request: &ToolSelectionRequest) -> ToolPromptCatalog {
        let mut catalog = self.inner.prompt_tools(request);
        catalog
            .active
            .retain_mut(|entry| retain_named(&entry.name, &mut entry.description));
        catalog
            .deferred
            .retain_mut(|entry| retain_named(&entry.name, &mut entry.description));
        if catalog.deferred.is_empty() {
            catalog.active.retain(|entry| entry.name != "ToolSearch");
        }
        catalog
    }

    fn tool_selection_input(&self, input: &str) -> String {
        serde_json::from_str::<SideInputEnvelope>(input)
            .map(|envelope| envelope.side_user_message)
            .unwrap_or_default()
    }
}

impl ToolDefinitionProvider for SideScopedTools {
    fn get_tool_definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions = self.inner.get_tool_definitions();
        definitions.retain_mut(retain_definition);
        definitions
    }

    fn get_tool_selection(&self, request: &ToolSelectionRequest) -> ToolSelection {
        let mut selection = self.inner.get_tool_selection(request);
        selection.retain_mut(|spec| retain_definition(&mut spec.definition));
        selection
    }
}

#[async_trait::async_trait]
impl ToolExecutorPort for SideScopedTools {
    fn build_function_invocation(
        &self,
        call_id: String,
        tool_name: String,
        arguments: Value,
    ) -> TalosResult<ToolInvocation> {
        self.inner
            .build_function_invocation(call_id, tool_name, arguments)
    }

    async fn execute_invocation_with_context(
        &self,
        invocation: ToolInvocation,
        context: ToolContext,
    ) -> ToolDispatchResult<ToolDispatchOutcome> {
        if !SIDE_TOOL_POLICY.is_allowed(&invocation.tool_name) {
            return Err(ToolDispatchFailure::classified(
                TalosError::new(
                    ErrorCode::PermissionDenied,
                    format!("Side chats cannot execute tool `{}`", invocation.tool_name),
                ),
                TalosToolErrorKind::PermissionRejection,
                Some(GATE_SOURCE_SIDE_POLICY),
            ));
        }
        self.inner
            .execute_invocation_with_context(invocation, context)
            .await
    }

    fn tool_supports_parallel(&self, name: &str, workspace_roots: &[&std::path::Path]) -> bool {
        SIDE_TOOL_POLICY.is_allowed(name)
            && self.inner.tool_supports_parallel(name, workspace_roots)
    }

    fn tool_is_mutating(&self, name: &str) -> bool {
        self.inner.tool_is_mutating(name)
    }

    fn image_store(&self) -> Option<Arc<dyn ToolImageStore>> {
        self.inner.image_store()
    }

    fn build_context(
        &self,
        session_id: String,
        user_id: String,
        kernel_config: Option<Arc<AgentKernelConfig>>,
    ) -> ToolContext {
        self.inner
            .build_context(session_id, user_id, kernel_config)
            .with_tool_search_filter(|entry| {
                retain_named(&entry.public_name, &mut entry.description)
            })
    }
}
