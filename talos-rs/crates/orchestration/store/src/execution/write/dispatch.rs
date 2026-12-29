//! Durable append modes for provider progress and conditional steering dispatch.
use super::*;
use talos_agent_api::AgentMessage;

impl SqliteExecutionStore {
    /// Events, reducer checkpoint and terminal ownership update share one transaction.
    pub async fn append(
        &self,
        session: &AgentSessionContext,
        events: Vec<AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
        settlement: Option<AgentExecutionSettlement>,
    ) -> TalosResult<()> {
        self.append_checked(session, events, checkpoint, settlement, None)
            .await
            .map(|_| ())
    }

    pub async fn dispatch_steering(
        &self,
        session: &AgentSessionContext,
        events: Vec<AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
    ) -> TalosResult<bool> {
        let inputs = events
            .iter()
            .filter_map(|e| match &e.payload {
                AgentEventPayload::MessageCompleted(message) => Some(message.clone()),
                _ => None,
            })
            .collect();
        self.append_checked(session, events, checkpoint, None, Some(inputs))
            .await
    }
}

pub(super) async fn matches(
    tx: &mut Transaction<'_, Sqlite>,
    generation: u64,
    identity: &AgentTurnRef,
    inputs: &[AgentMessage],
) -> TalosResult<bool> {
    let pending = crate::execution::steering::pending_in(
        tx,
        &identity.session_id,
        generation,
        std::slice::from_ref(&identity.turn_id),
        i64::MAX,
    )
    .await?;
    Ok(pending == inputs)
}
