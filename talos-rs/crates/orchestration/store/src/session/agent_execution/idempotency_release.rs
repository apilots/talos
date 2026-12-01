//! Release uncommitted command leases and retain durable Git placement receipts.

use super::{validate_lease, CommandLease, DatabaseSessionStore, IdempotentCommand, TalosResult};

pub(in crate::session::agent_execution) async fn release(
    store: &DatabaseSessionStore,
    lease: CommandLease,
) -> TalosResult<()> {
    validate_lease(&lease)?;
    let mut transaction = store.begin_session_transaction(&lease.session_id).await?;
    // A Git placement can commit before Agent admission. Keep its original Turn
    // identity and hash. The reserved-row constraint requires a positive
    // expiration, so use the first millisecond of the epoch to release it.
    if lease.command == IdempotentCommand::TurnSubmission {
        let retained = transaction.query(
            "UPDATE agent_command_idempotency SET lease_expires_at = 1
             WHERE session_id = ?1 AND command = ?2 AND idempotency_key = ?3
               AND status = 'reserved' AND lease_id = ?4
               AND EXISTS (
                   SELECT 1 FROM visible_agent_events WHERE session_id = ?1 AND turn_id = ?5
                   AND sequence IS NULL AND json_extract(payload_json, '$.content.type') = 'gitPlacement'
               ) RETURNING turn_id",
            &[&lease.session_id, lease.command.as_str(), &lease.idempotency_key, &lease.lease_id, &lease.turn_id],
        ).await?;
        if !retained.is_empty() {
            transaction.commit().await?;
            return Ok(());
        }
    }
    let query = match lease.command {
        IdempotentCommand::TurnSubmission => {
            r#"
            DELETE FROM agent_command_idempotency
            WHERE session_id = ? AND command = ? AND idempotency_key = ?
              AND status = 'reserved' AND lease_id = ?
              AND NOT EXISTS (
                  SELECT 1 FROM visible_agent_events
                  WHERE session_id = ? AND turn_id = ? AND sequence = 1
              )
            "#
        }
        IdempotentCommand::TurnInput => {
            r#"
            DELETE FROM agent_command_idempotency
            WHERE session_id = ? AND command = ? AND idempotency_key = ?
              AND status = 'reserved' AND lease_id = ?
            "#
        }
    };
    let params = match lease.command {
        IdempotentCommand::TurnSubmission => vec![
            lease.session_id.as_str(),
            lease.command.as_str(),
            lease.idempotency_key.as_str(),
            lease.lease_id.as_str(),
            lease.session_id.as_str(),
            lease.turn_id.as_str(),
        ],
        IdempotentCommand::TurnInput => vec![
            lease.session_id.as_str(),
            lease.command.as_str(),
            lease.idempotency_key.as_str(),
            lease.lease_id.as_str(),
        ],
    };
    transaction.execute(query, &params).await?;
    transaction.commit().await?;
    Ok(())
}
