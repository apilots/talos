//! Live notifications wake the same delivery loop used for reconnects.
use super::{ActiveTimelineStream, AgentExecutionDriver};
use agent_protocol::{
    AgentExecutionSettlement, AgentProgressEventReceiver, AgentRunSettlement,
    AgentRunSettlementReceiver, AgentSessionEventsParams,
};
use talos_agent_api::AgentEventPayload;
use talos_error::{TalosError, TalosResult};

impl AgentExecutionDriver {
    pub(super) async fn drive(
        &self,
        active: ActiveTimelineStream,
        mut events: AgentProgressEventReceiver,
        settlement: AgentRunSettlementReceiver,
        observation_stop: tokio_util::sync::CancellationToken,
    ) -> TalosResult<Option<AgentRunSettlement>> {
        let mut batch = Vec::with_capacity(64);
        loop {
            tokio::select! {
                biased;
                _ = observation_stop.cancelled() => return Ok(None),
                count = events.recv_many(&mut batch, 64) => {
                    if count == 0 { break; }
                    batch.clear();
                    if let Err(error) = self
                        .deliver_progress_events(
                            &active.session,
                            &active.identity,
                            active.admitted_through,
                        )
                        .await
                    {
                        self.report_warning(&active.identity, error).await;
                    }
                }
            }
        }
        let received = tokio::select! {
            biased;
            _ = observation_stop.cancelled() => return Ok(None),
            received = settlement.recv() => received,
        };
        let settlement = match received {
            Ok(settlement) => settlement,
            Err(error) => {
                return self
                    .recover_failed_execution(&active, &error)
                    .await
                    .map(Some)
            }
        };
        let terminal_finished = matches!(&settlement, AgentRunSettlement::Finished { .. });
        self.deliver_final_events(&active.session, &active, terminal_finished)
            .await?;
        Ok(Some(settlement))
    }

    /// A product/transport failure does not interrupt an admitted Worker or
    /// manufacture its terminal outcome. Recovery observes its durable facts.
    pub(super) async fn recover_failed_execution(
        &self,
        active: &ActiveTimelineStream,
        error: &TalosError,
    ) -> TalosResult<AgentRunSettlement> {
        let mut after_cursor = self
            .event_service
            .cursor_before_event(&active.identity, active.admitted_through.max(1))
            .await?;
        let mut attempts = 0;
        while attempts < 50 {
            let page = self
                .coordinator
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
            .context("Worker execution has not yet published a settlement"))
    }
}
