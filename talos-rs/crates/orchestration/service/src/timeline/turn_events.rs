//! Bounded-page scans of one Turn's canonical facts at a fixed durable tail.

use talos_agent_api::{AgentEvent, AgentTurnRef};
use talos_error::{TalosError, TalosResult};
use talos_store::session::{AgentEventRecord, AgentExecutionStore};

const TURN_EVENT_PAGE_SIZE: usize = 2048;

/// Scan canonical events at the current Session tail without building wire objects.
pub(crate) async fn scan_turn_events(
    store: &dyn AgentExecutionStore,
    identity: &AgentTurnRef,
    mut visit: impl FnMut(AgentEvent) -> TalosResult<()> + Send,
) -> TalosResult<()> {
    let Some(tail) = store.agent_turn_tail(identity).await? else {
        return Ok(());
    };
    scan_turn_events_through(store, identity, tail, |record| visit(record.event)).await
}

/// Visit complete Turn history without treating a page limit as a Turn limit.
/// Callers retain only their required projection; this does not collect a transcript.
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
