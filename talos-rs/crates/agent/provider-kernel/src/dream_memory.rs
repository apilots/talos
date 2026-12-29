use std::{future::Future, pin::Pin, sync::Arc};
use talos_error::TalosResult;
use talos_llm_provider::{ChatMessage, ChatResponse};
use talos_memory::{
    DreamMemoryDate, DreamMemoryDayRevision, DreamMemoryDaySnapshot, DreamMemoryFormationStore,
    DreamMemoryWriteRequest, MemoryScope,
};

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

/// Compaction still saves child-local summaries. No workspace candidates leave a Side.
pub(crate) struct PrivateDreamMemory;

impl DreamMemoryFormationStore for PrivateDreamMemory {
    fn read_day<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        date: DreamMemoryDate,
    ) -> Pin<Box<dyn Future<Output = TalosResult<DreamMemoryDaySnapshot>> + Send + 'a>> {
        Box::pin(async move {
            Ok(DreamMemoryDaySnapshot::new(
                date,
                DreamMemoryDayRevision::Missing,
                Vec::new(),
            ))
        })
    }

    fn write<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        _request: DreamMemoryWriteRequest,
    ) -> Pin<Box<dyn Future<Output = TalosResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

impl KernelAgentProvider {
    pub(crate) fn compaction_memory(
        &self,
        turn: &talos_agent::AgentContext,
    ) -> Arc<dyn DreamMemoryFormationStore> {
        if matches!(
            &turn.tree_identity,
            talos_types::SessionTreeIdentity::Side { .. }
        ) {
            Arc::new(PrivateDreamMemory)
        } else {
            self.dream_memory_store.clone()
        }
    }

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
                producer: talos_memory::MemoryProducer::Provider(context.provider_kind),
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
