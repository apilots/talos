//! Worker receipts and replay around Provider-owned Dream Memory formation.
use std::sync::Arc;

use agent_protocol::{AgentResult, DreamMemoryFormation, DreamMemoryParams, DreamMemoryResult};
use talos_agent::AgentProvider;

impl<P: AgentProvider> crate::harness::WorkerHarness<P> {
    pub(super) async fn form_memory(
        &self,
        params: DreamMemoryParams,
    ) -> AgentResult<DreamMemoryResult> {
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
            .form_dream_memory(context.clone(), |messages| async move {
                let (response, usage) =
                    crate::builtin_model::chat(&self.config, &self.model_router, messages).await?;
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
            })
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
