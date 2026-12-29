use std::sync::Arc;
use talos_agent::{AgentResult, AgentRunCheckpoint, AgentSessionContext, ExecutionEventJournal};
struct StoreEventJournal(Arc<talos_store::SqliteExecutionStore>);

#[async_trait::async_trait]
impl ExecutionEventJournal for StoreEventJournal {
    async fn pending_steering(
        &self,
        session: &AgentSessionContext,
        turn_id: &str,
    ) -> AgentResult<Vec<talos_agent_api::AgentMessage>> {
        self.0
            .pending_steering(session, &[turn_id.to_owned()], i64::MAX)
            .await
    }

    async fn dispatch_steering(
        &self,
        session: &AgentSessionContext,
        events: Vec<talos_agent_api::AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
    ) -> AgentResult<bool> {
        self.0.dispatch_steering(session, events, checkpoint).await
    }

    async fn admit(
        &self,
        session: &AgentSessionContext,
        command: &agent_protocol::AgentExecutionCommand,
        events: Vec<talos_agent_api::AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
    ) -> AgentResult<()> {
        self.0.admit(session, command, events, checkpoint).await
    }

    async fn append(
        &self,
        session: &AgentSessionContext,
        events: Vec<talos_agent_api::AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
        settlement: Option<agent_protocol::AgentExecutionSettlement>,
    ) -> AgentResult<()> {
        self.0.append(session, events, checkpoint, settlement).await
    }
}

pub(super) fn event_journal(
    store: Arc<talos_store::SqliteExecutionStore>,
) -> Arc<dyn ExecutionEventJournal> {
    Arc::new(StoreEventJournal(store))
}
