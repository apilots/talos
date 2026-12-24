use talos_error::TalosResult;
use talos_llm_provider::{ChatMessage, ChatResponse};
use talos_memory::MemoryScope;

use crate::KernelAgentProvider;

/// Configured auxiliary model used only by the built-in Provider.
pub type MemoryModel = std::sync::Arc<
    dyn Fn(
            Vec<ChatMessage>,
        ) -> talos_agent::AgentFuture<
            'static,
            TalosResult<(ChatResponse, agent_protocol::AgentMemoryModelUsage)>,
        > + Send
        + Sync,
>;

impl KernelAgentProvider {
    pub(crate) async fn form_session_memory<F, Fut>(
        &self,
        context: talos_agent::AgentSessionContext,
        model_call: F,
    ) -> TalosResult<Option<u64>>
    where
        F: FnOnce(Vec<ChatMessage>) -> Fut,
        Fut: std::future::Future<Output = TalosResult<ChatResponse>>,
    {
        let memory_scope = MemoryScope {
            workspace_id: context.workspace.workspace_id.clone(),
            user_id: context.workspace.user_id.clone(),
            workspace_root: context.workspace.root.clone(),
        };
        let prompt_context = self.prompt_context(&context);
        let mut kernel_config = self
            .base_kernel_config
            .read()
            .expect("Kernel config lock poisoned")
            .clone();
        kernel_config.workspace_dir = context.workspace.root.to_string_lossy().into_owned();
        let result = talos_agent_kernel::form_dream_session_memory(
            talos_agent_kernel::MemoryFormationParams {
                session_id: &context.session_id,
                producer_agent_id: match &self.key {
                    talos_agent::ProviderInstanceKey::Shared(kind) => kind.as_str(),
                    talos_agent::ProviderInstanceKey::Agent(id) => id.as_str(),
                },
                dream_memory_store: self.dream_memory_store.as_ref(),
                memory_scope: &memory_scope,
                session_artifact_store: self.session_artifact_store.as_ref(),
                session_prompt_context_source: &prompt_context,
                memory_progress_store: self.memory_progress_store.as_ref(),
                kernel_config: &kernel_config,
            },
            model_call,
        )
        .await?;
        Ok(result.covers_until_seq)
    }
}
