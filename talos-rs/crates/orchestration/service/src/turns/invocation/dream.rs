use std::sync::Arc;

use talos_error::{ErrorCode, TalosError};
use talos_run_control::{ActiveRunControl, CancellationPolicy, RunTaskCompletion, RunTermination};

use super::settlement::{cleanup_confirmed, cleanup_error, spawn_error};
use super::{DefaultAgentHarness, RUN_COMPLETION_TIMEOUT};
use talos_agent::{
    AgentOperationControl, AgentProvider, AgentResult, AgentSessionContext, MemoryUsageObserver,
};

impl<P: AgentProvider> DefaultAgentHarness<P> {
    pub(super) async fn run_session_memory(
        &self,
        session: AgentSessionContext,
        observe: MemoryUsageObserver,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> AgentResult<Option<u64>> {
        if cancellation.is_cancelled() {
            return Err(TalosError::new(
                ErrorCode::Cancelled,
                "Dream Memory formation was cancelled.",
            ));
        }
        self.validate_session_context(&session)?;
        let cache_key = super::SessionCacheKey::from(&session);
        // Memory formation requires the same idle Session admission as clear.
        let (operation_id, invocation_id, control, _) =
            self.reserve_session_operation(&cache_key, false)?;
        let completion_id = operation_id.clone();
        let session_id = session.session_id.clone();
        let harness = self.clone();
        let (mut sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = {
                let formation = harness.call_memory_provider(session, observe, control.clone());
                tokio::pin!(formation);
                tokio::select! {
                    result = &mut formation => result,
                    () = async {
                        tokio::select! {
                            () = sender.closed() => (),
                            () = cancellation.cancelled() => (),
                        }
                    } => {
                        control.settle(RunTermination::Cancelled {
                            policy: CancellationPolicy { grace: RUN_COMPLETION_TIMEOUT },
                        }).await;
                        formation.await
                    }
                }
            };
            let settlement = control
                .settle(RunTermination::Completed {
                    timeout: RUN_COMPLETION_TIMEOUT,
                })
                .await;
            let result = if cleanup_confirmed(&settlement) {
                harness.finish_session_operation(&cache_key, &operation_id, invocation_id, None);
                result
            } else {
                harness.keep_session_cleanup_pending(
                    &cache_key,
                    &operation_id,
                    invocation_id,
                    control,
                );
                Err(cleanup_error(&settlement))
            };
            if let Err(Err(error)) = sender.send(result) {
                talos_logging::report_error(&error);
            }
        });
        let result = receiver.await.map_err(|error| {
            TalosError::from_source(
                ErrorCode::RunCleanupUnconfirmed,
                "Dream Memory operation stopped.",
                error,
            )
        })??;
        use crate::turns::session_gate;
        session_gate::provider_cleanup_completed(
            &session_id,
            &completion_id,
            session_gate::CleanupOperation::Dream,
        );
        Ok(result)
    }

    async fn call_memory_provider(
        &self,
        context: AgentSessionContext,
        observe: MemoryUsageObserver,
        control: Arc<ActiveRunControl>,
    ) -> AgentResult<Option<u64>> {
        let provider = self.inner.provider.clone();
        let provider_control = AgentOperationControl::from_run_control(&control);
        let task = control.tasks().spawn(move |cancellation| async move {
            let result = tokio::select! {
                biased;
                () = cancellation.requested() => Err(TalosError::new(ErrorCode::Cancelled, "Dream Memory formation was cancelled.")),
                result = provider.form_dream_memory(context, observe, provider_control) => result,
            };
            RunTaskCompletion::Confirmed(result)
        }).map_err(spawn_error)?;
        task.await.map_err(|error| {
            TalosError::internal_with_source("Dream Memory Provider task stopped.", error)
        })?
    }
}
