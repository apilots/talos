//! Patch persisted Session records atomically in SQLite.

use talos_error::TalosResult;

use super::DatabaseSessionStore;

impl DatabaseSessionStore {
    pub(super) async fn clear_session_history_record(&self, session_id: &str) -> TalosResult<bool> {
        let mut transaction = self.storage.begin_transaction().await?;
        super::super::delivery::ensure_settled(&mut *transaction, &[session_id]).await?;

        let affected = transaction
            .execute(
                r#"
                UPDATE sessions
                SET history_generation = history_generation + 1, delivered_offset = 0
                WHERE session_key = ?
                "#,
                &[session_id],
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
