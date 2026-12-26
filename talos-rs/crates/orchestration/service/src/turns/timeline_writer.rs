//! Live notifications wake the same delivery loop used for reconnects.
use super::delivery::ActiveTimelineStream;
use super::TurnService;
use agent_protocol::{
    AgentExecutionSettlement, AgentProgressEventReceiver, AgentRunSettlement,
    AgentRunSettlementReceiver, AgentSessionEventsParams,
};
use talos_agent_api::AgentEventPayload;
use talos_error::{TalosError, TalosResult};

impl TurnService {
    pub(super) async fn drive(
        &self,
        active: ActiveTimelineStream,
        mut events: AgentProgressEventReceiver,
        settlement: AgentRunSettlementReceiver,
        _session: &agent_protocol::AgentSessionContext,
        identity: &talos_agent_api::AgentTurnRef,
        cleanup_state: super::settlement::TurnCleanupState,
    ) -> TalosResult<AgentRunSettlement> {
        let mut batch = Vec::with_capacity(64);
        loop {
            let count = events.recv_many(&mut batch, 64).await;
            if count == 0 {
                break;
            }
            batch.clear();
            if let Err(error) = self
                .deliver_progress_events(&active.session, &active.identity, active.admitted_through)
                .await
            {
                self.report_warning(&active.identity, error).await;
            }
        }
        let settlement = match settlement.recv().await {
            Ok(settlement) => settlement,
            Err(error) => return self.recover_failed_execution(&active, &error).await,
        };
        let is_confirmed = !matches!(
            &settlement,
            AgentRunSettlement::Finished { result: Err(error), .. }
                if error.is_code(talos_error::ErrorCode::RunCleanupUnconfirmed)
        );
        if is_confirmed {
            self.release_cleanup_state(&cleanup_state, identity, &settlement)
                .await;
        }
        let terminal_finished = matches!(&settlement, AgentRunSettlement::Finished { .. });
        self.deliver_final_events(&active.session, &active, terminal_finished)
            .await?;
        Ok(settlement)
    }

    /// A product/transport failure does not interrupt an admitted Turn or
    /// manufacture its terminal outcome. Recovery observes its durable facts.
    pub(super) async fn recover_failed_execution(
        &self,
        active: &ActiveTimelineStream,
        error: &TalosError,
    ) -> TalosResult<AgentRunSettlement> {
        let mut after_cursor = self
            .delivery
            .event_service
            .cursor_before_event(&active.identity, active.admitted_through.max(1))
            .await?;
        let mut attempts = 0;
        while attempts < 50 {
            let page = self
                .core
                .read_session_events(AgentSessionEventsParams {
                    session: active.session.clone(),
                    after_cursor: after_cursor.clone(),
                    limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
                })
                .await?;
            page.validate(&active.identity.session_id, after_cursor.as_ref())?;
            for fact in page.events {
                let event = fact.event;
                // A continuation cannot reuse an earlier waiting receipt on the same Turn.
                if event.identity != active.identity || event.sequence <= active.admitted_through {
                    continue;
                }
                let Some(settlement) = fact.settlement else {
                    continue;
                };
                let terminal_finished =
                    matches!(settlement, AgentExecutionSettlement::Finished { .. });
                self.deliver_final_events(&active.session, active, terminal_finished)
                    .await?;
                return Ok(match settlement {
                    AgentExecutionSettlement::WaitingForInput { metrics } => {
                        agent_protocol::AgentRunSettlement::WaitingForInput { event, metrics }
                    }
                    AgentExecutionSettlement::Finished { metrics, .. } => {
                        let result = match &event.payload {
                            AgentEventPayload::TurnFailed(failed) => {
                                Err(failed.error.clone().into())
                            }
                            _ => Ok(()),
                        };
                        agent_protocol::AgentRunSettlement::Finished {
                            event,
                            metrics,
                            result,
                        }
                    }
                });
            }
            after_cursor = Some(page.next_cursor);
            if !page.has_more {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
        Err(error
            .clone()
            .context("Execution has not yet published a settlement"))
    }
}
