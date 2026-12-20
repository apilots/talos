//! Patch persisted Session records atomically in SQLite.

use talos_error::TalosResult;

use super::DatabaseSessionStore;

impl DatabaseSessionStore {
    pub(super) async fn clear_session_history_record(
        &self,
        session_id: &str,
        cleared_at: u64,
    ) -> TalosResult<bool> {
        let mut transaction = self.storage.begin_transaction().await?;
        super::super::delivery::ensure_settled(&mut *transaction, &[session_id]).await?;

        transaction
            .execute(
                "DELETE FROM agent_command_idempotency WHERE session_id = ?",
                &[session_id],
            )
            .await?;
        transaction
            .execute(
                "DELETE FROM session_dream_cursors WHERE session_id=?",
                &[session_id],
            )
            .await?;
        let cleared_at = cleared_at.to_string();
        let affected = transaction
            .execute(
                r#"
                UPDATE sessions
                SET last_activity = ?, memory_processed_until_event_seq = 0,
                    history_generation = history_generation + 1, delivered_offset = 0, dream_ready_offset = 0
                WHERE session_key = ?
                "#,
                &[cleared_at.as_str(), session_id],
            )
            .await?;
        if affected == 0 {
            transaction.rollback().await?;
            return Ok(false);
        }
        transaction.commit().await?;
        Ok(true)
    }
}
