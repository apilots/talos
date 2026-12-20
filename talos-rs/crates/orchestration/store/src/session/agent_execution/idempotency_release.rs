//! Release uncommitted command leases and retain durable Git placement receipts.

use super::{validate_lease, CommandLease, DatabaseSessionStore, TalosResult};

pub(in crate::session::agent_execution) async fn release(
    store: &DatabaseSessionStore,
    lease: CommandLease,
    disposition: super::CommandRelease,
) -> TalosResult<()> {
    validate_lease(&lease)?;
    let mut transaction = store.storage.begin_transaction().await?;
    if disposition == super::CommandRelease::Retain {
        let now = chrono::Utc::now().timestamp_millis().to_string();
        transaction.execute(
            "UPDATE agent_command_idempotency SET lease_expires_at=min(lease_expires_at,CAST(?5 AS INTEGER))
             WHERE session_id=?1 AND command=?2 AND idempotency_key=?3
               AND status='reserved' AND lease_id=?4",
            &[&lease.session_id, lease.command.as_str(), &lease.idempotency_key, &lease.lease_id, &now],
        ).await?;
        transaction.commit().await?;
        return Ok(());
    }
    transaction
        .execute(
            "DELETE FROM agent_command_idempotency
         WHERE session_id=? AND command=? AND idempotency_key=?
           AND status='reserved' AND lease_id=?
           AND history_generation=COALESCE((SELECT history_generation FROM sessions WHERE session_key=?), 0)",
            &[
                &lease.session_id,
                lease.command.as_str(),
                &lease.idempotency_key,
                &lease.lease_id,
                &lease.session_id,
            ],
        )
        .await?;
    transaction.commit().await?;
    Ok(())
}
