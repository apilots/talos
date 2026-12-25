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
    ) -> AgentResult<Option<u64>> {
        self.validate_session_context(&session)?;
        let cache_key = super::SessionCacheKey::from(&session);
        // Memory formation requires the same idle Session admission as clear.
        let (operation_id, invocation_id, control, _) =
            self.reserve_session_operation(&cache_key, false)?;
        let harness = self.clone();
        let (mut sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = {
                let formation = harness.call_memory_provider(session, observe, control.clone());
                tokio::pin!(formation);
                tokio::select! {
                    result = &mut formation => result,
                    () = sender.closed() => {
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
        receiver.await.map_err(|error| {
            TalosError::internal_with_source("Dream Memory operation stopped.", error)
        })?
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
