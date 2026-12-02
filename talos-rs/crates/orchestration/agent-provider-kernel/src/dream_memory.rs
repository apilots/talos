use talos_agent::{AgentMemoryFormationResult, AgentSessionContext};
use talos_error::TalosResult;
use talos_llm_provider::{ChatMessage, ChatResponse};
use talos_memory::MemoryScope;

use crate::{KernelAgentProvider, KernelSessionPromptContextSource};

pub(crate) async fn form<F, Fut>(
    provider: &KernelAgentProvider,
    context: AgentSessionContext,
    model_call: F,
) -> TalosResult<AgentMemoryFormationResult>
where
    F: FnOnce(Vec<ChatMessage>) -> Fut,
    Fut: std::future::Future<Output = TalosResult<ChatResponse>>,
{
    let prompt_context = KernelSessionPromptContextSource::new(
        provider.session_history_reader.clone(),
        provider.session_artifact_store.clone(),
        context.workspace.root.clone(),
        context.session_id.clone(),
    );
    let mut kernel_config = provider
        .base_kernel_config
        .read()
        .expect("Kernel config lock poisoned")
        .clone();
    kernel_config.workspace_dir = context.workspace.root.to_string_lossy().into_owned();
    let memory_scope = MemoryScope {
        workspace_id: context.workspace.workspace_id,
        user_id: context.workspace.user_id,
        workspace_root: context.workspace.root,
    };
    let result = talos_agent_kernel::form_dream_session_memory(
        talos_agent_kernel::MemoryFormationParams {
            session_id: &context.session_id,
            producer_agent_id: &provider.agent_id,
            dream_memory_store: provider.dream_memory_store.as_ref(),
            memory_scope: &memory_scope,
            session_artifact_store: provider.session_artifact_store.as_ref(),
            session_prompt_context_source: &prompt_context,
            memory_progress_store: provider.memory_progress_store.as_ref(),
            kernel_config: &kernel_config,
        },
        model_call,
    )
    .await?;
    Ok(AgentMemoryFormationResult {
        covers_until_seq: result.covers_until_seq,
    })
}
