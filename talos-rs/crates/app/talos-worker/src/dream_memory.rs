//! Kernel-specific Dream composition behind the existing Worker Harness entry point.
use std::sync::{Arc, RwLock};

use agent_protocol::{
    AgentFuture, AgentResult, DreamMemoryFormation, DreamMemoryParams, DreamMemoryResult,
};

pub(crate) type DreamMemoryHandler = Arc<
    dyn Fn(DreamMemoryParams) -> AgentFuture<'static, AgentResult<DreamMemoryResult>> + Send + Sync,
>;

pub(crate) struct KernelDreamMemory {
    pub provider: talos_agent_provider_kernel::KernelAgentProvider,
    pub config: Arc<RwLock<talos_config::Config>>,
    pub model_router: Arc<dyn talos_llm_provider::LlmProviderRouter>,
    pub history: Arc<talos_store::execution::WorkerExecutionStore>,
}

impl KernelDreamMemory {
    pub fn into_handler(self) -> DreamMemoryHandler {
        let formation = Arc::new(self);
        Arc::new(move |params| {
            let formation = formation.clone();
            Box::pin(async move { formation.form(params).await })
        })
    }

    async fn form(&self, params: DreamMemoryParams) -> AgentResult<DreamMemoryResult> {
        let replay = self.history.read_dream_formation(&params).await?;
        if replay.formation.is_some() {
            return Ok(replay);
        }
        let context = params.session;
        let observation = Arc::new(tokio::sync::Mutex::new(None));
        let observed = observation.clone();
        let history = self.history.clone();
        let session = context.clone();
        let result = self
            .provider
            .resources_for(&context)?
            .form_dream_memory(
                talos_agent_provider_kernel::KernelDreamMemoryParams {
                    session_id: context.session_id.clone(),
                    workspace_root: context.workspace.root.clone(),
                    memory_scope: talos_memory::MemoryScope {
                        workspace_id: context.workspace.workspace_id.clone(),
                        user_id: context.workspace.user_id.clone(),
                        workspace_root: context.workspace.root.clone(),
                    },
                },
                |messages| async move {
                    let (response, usage) =
                        crate::builtin_model::chat(&self.config, &self.model_router, messages)
                            .await?;
                    let formation = DreamMemoryFormation {
                        covers_until_seq: None,
                        model_usage: usage,
                        failure: Some(
                            talos_error::TalosError::new(
                                talos_error::ErrorCode::ServiceUnavailable,
                                "Dream Memory formation was interrupted after its model call.",
                            )
                            .to_api_error(),
                        ),
                    };
                    let cursor = history.append_dream_formation(&session, &formation).await?;
                    *observed.lock().await = Some((cursor, formation));
                    Ok(response)
                },
            )
            .await;
        let Some((cursor, mut formation)) = observation.lock().await.take() else {
            result?;
            return Ok(replay);
        };
        match result {
            Ok(result) => {
                formation.covers_until_seq = result.covers_until_seq;
                formation.failure = None;
            }
            Err(error) => {
                talos_logging::report_error(&error);
                formation.failure = Some(error.to_api_error());
            }
        }
        self.history
            .finish_dream_formation(&context, &cursor, &formation)
            .await?;
        Ok(DreamMemoryResult {
            formation: Some(formation),
            next_cursor: cursor,
            processed_until_seq: self.history.memory_progress(&context.session_id).await?,
        })
    }
}
