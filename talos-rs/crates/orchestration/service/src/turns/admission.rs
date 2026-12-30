//! Project a committed invocation through the existing Timeline writer.
use super::delivery::{next_execution_id, ActiveTimelineStream};
use super::TurnService;
use agent_protocol::AgentRunSettlement;
use std::sync::Arc;
use talos_error::TalosError;
use talos_harness::{AdmittedRun, Completion, Execution};
use tokio::sync::{oneshot, watch};

impl TurnService {
    #[cfg(test)]
    pub(crate) fn test_execution(&self) -> Execution {
        self.execution()
    }

    pub(super) fn execution(&self) -> Execution {
        let service = Arc::new(self.clone());
        let progress = service.clone();
        Execution::new(
            self.core.clone(),
            self.queue.clone(),
            Arc::new(move |run| Box::pin(service.clone().consume_run(run))),
            Some(Arc::new(move |root, generation| {
                let service = progress.clone();
                Box::pin(async move { Ok(service.side_progress(&root, generation).await?.1) })
            })),
        )
    }

    async fn consume_run(self: Arc<Self>, run: AdmittedRun) -> Completion {
        let AdmittedRun {
            admitted_through,
            identity,
            session,
            events,
            settlement,
            cleanup_state,
        } = run;
        if let Err(error) = self
            .deliver_progress_events(&session, &identity, admitted_through)
            .await
        {
            self.report_warning(&identity, error).await;
        }
        let (completion_tx, completion_rx) = oneshot::channel();
        let (terminal_commit_tx, _terminal_commit_rx) = watch::channel(false);
        let active = ActiveTimelineStream {
            execution_id: next_execution_id(),
            admitted_through,
            identity: identity.clone(),
            session,
            terminal_commit_tx,
        };
        self.delivery.register_stream(active.clone());
        let turns = self.clone();
        let task_active = active.clone();
        let task_cleanup = cleanup_state.clone();
        let task = tokio::spawn(async move {
            turns
                .drive(task_active, events, settlement, task_cleanup)
                .await
        });
        let task = tokio_util::task::AbortOnDropHandle::new(task);
        let turns = self.clone();
        self.delivery.spawn(async move {
            let result = match task.await {
                Ok(result) => result,
                Err(source) => {
                    let error = TalosError::internal_with_source(
                        "The Agent execution task stopped unexpectedly.",
                        source,
                    );
                    turns.recover_failed_execution(&active, &error).await
                }
            };
            if let Ok(settlement) = &result {
                cleanup_state.release(&identity, settlement).await;
            }
            if matches!(&result, Ok(AgentRunSettlement::Finished { .. })) {
                active.terminal_commit_tx.send_replace(true);
            }
            turns.delivery.remove_stream(&active);
            drop(cleanup_state);
            let needs_delivery = match &result {
                Ok(AgentRunSettlement::Finished {
                    result: Err(error), ..
                }) => {
                    talos_logging::report_error(error);
                    false
                }
                Ok(_) => false,
                Err(error) => {
                    turns.report_warning(&identity, error.clone()).await;
                    true
                }
            };
            // Signal completion before acquiring any new lease or running post-run settlement.
            let _ = completion_tx.send(result);
            turns.settle_after_run(&identity, needs_delivery).await;
        });
        completion_rx
    }
}
