//! Complete command leases from authenticated admissions.
use super::conflict;
use agent_protocol::AgentCommittedEvent;
use talos_agent_api::{AgentEventPayload, AgentMessageRole};
use talos_error::TalosResult;
use talos_storage::StorageTransaction;

pub(super) async fn project(
    tx: &mut dyn StorageTransaction,
    fact: &AgentCommittedEvent,
) -> TalosResult<()> {
    let event = &fact.event;
    if let Some(command) = &fact.command {
        let AgentEventPayload::MessageCompleted(message) = &event.payload else {
            return Err(conflict("Command provenance requires a completed Input"));
        };
        if message.role != AgentMessageRole::User {
            return Err(conflict("Command provenance requires User input"));
        }
        let affected = tx.execute("UPDATE agent_command_idempotency SET status='completed',outcome='accepted',committed_event_seq=?,lease_id=NULL,lease_expires_at=NULL,updated_at=? WHERE session_id=? AND command=? AND idempotency_key=? AND request_id=? AND turn_id=? AND message_id=? AND status='reserved'", &[&fact.cursor.offset.to_string(),&chrono::Utc::now().timestamp_millis().to_string(),&event.identity.session_id,command.command.as_str(),&command.idempotency_key,&command.request_id,&event.identity.turn_id,&message.message_id]).await?;
        if affected == 1 {
            super::super::agent_execution::idempotency::record_completion(
                tx,
                &event.identity.session_id,
                command.command,
                &command.idempotency_key,
            )
            .await?;
        }
    }
    Ok(())
}
