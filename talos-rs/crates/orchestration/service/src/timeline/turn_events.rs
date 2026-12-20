//! Bounded-page scans of one Turn's canonical facts at a fixed durable tail.

use talos_agent_api::AgentTurnRef;
use talos_error::{TalosError, TalosResult};
#[cfg(test)]
use talos_store::session::{AgentEventRecord, AgentExecutionStore};

#[cfg(test)]
const TURN_EVENT_PAGE_SIZE: usize = 2048;

/// Visit complete Turn history without treating a page limit as a Turn limit.
/// Callers retain only their required projection; this does not collect a transcript.
#[cfg(test)]
pub(super) async fn scan_turn_events_through(
    store: &dyn AgentExecutionStore,
    identity: &AgentTurnRef,
    through_event_seq: i64,
    mut visit: impl FnMut(AgentEventRecord) -> TalosResult<()> + Send,
) -> TalosResult<()> {
    let mut after = 0;
    loop {
        let events = store
            .list_agent_turn_events_through(
                identity,
                after,
                through_event_seq,
                TURN_EVENT_PAGE_SIZE,
            )
            .await?;
        if events.is_empty() {
            return Err(TalosError::internal(
                "canonical Turn scan ended before its captured tail",
            ));
        }
        for event in events {
            after = event.event.sequence;
            let at_tail = event.event_seq == through_event_seq;
            visit(event)?;
            if at_tail {
                return Ok(());
            }
        }
    }
}

impl super::TimelineEventService {
    pub(crate) async fn cursor_before_event(
        &self,
        first: &AgentTurnRef,
        sequence: u64,
    ) -> TalosResult<Option<agent_protocol::AgentSessionEventCursor>> {
        #[cfg(test)]
        if self.sessions.is_none() {
            return Ok(None);
        }

        let page = self
            .timeline(
                &first.session_id,
                agent_protocol::SessionTimelineRequest {
                    turn_id: Some(first.turn_id.clone()),
                    sequence: Some(sequence),
                    limit: Some(1),
                    ..Default::default()
                },
            )
            .await?;
        Ok(page
            .previous_offset
            .map(|offset| agent_protocol::AgentSessionEventCursor {
                session_id: first.session_id.clone(),
                generation: page.generation,
                offset,
            }))
    }

    pub(crate) async fn scan_history(
        &self,
        (coordinator, scope): (
            &dyn talos_coordinator::AgentCoordinator,
            &agent_protocol::AgentSessionContext,
        ),
        first: &AgentTurnRef,
        sequence: u64,
        mut visit: impl FnMut(agent_protocol::AgentCommittedEvent) -> TalosResult<bool> + Send,
    ) -> TalosResult<bool> {
        if first.session_id != scope.session_id {
            return Err(TalosError::authorization_denied());
        }
        let mut after_cursor = self.cursor_before_event(first, sequence).await?;
        loop {
            let page = coordinator
                .read_session_events(agent_protocol::AgentSessionEventsParams {
                    session: scope.clone(),
                    after_cursor: after_cursor.clone(),
                    limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
                })
                .await?;
            page.validate(&scope.session_id, after_cursor.as_ref())?;
            for fact in page.events {
                if visit(fact)? {
                    return Ok(true);
                }
            }
            if !page.has_more {
                return Ok(false);
            }
            after_cursor = Some(page.next_cursor);
        }
    }
}
