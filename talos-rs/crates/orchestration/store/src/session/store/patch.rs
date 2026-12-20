//! Patch persisted Session records atomically in SQLite.

use talos_error::TalosResult;
use talos_types::{SessionUsage, DEFAULT_SESSION_TITLE};

use super::DatabaseSessionStore;
use crate::session::{PatchSessionParams, SessionRecord};
use crate::sqlite_helpers::encode_json;

impl DatabaseSessionStore {
    pub(super) async fn clear_session_history_record(
        &self,
        session_id: &str,
        cleared_at: u64,
    ) -> TalosResult<bool> {
        let mut transaction = self.storage.begin_transaction().await?;
        super::super::worker_projection::ensure_settled(&mut *transaction, &[session_id]).await?;

        // Worker has already cleared the generation. Drop any lagging activity marker.
        transaction
            .execute(
                "DELETE FROM agent_active_turns WHERE session_id = ?",
                &[session_id],
            )
            .await?;
        transaction
            .execute(
                "DELETE FROM agent_command_idempotency WHERE session_id = ?",
                &[session_id],
            )
            .await?;
        transaction
            .execute(
                "DELETE FROM worker_projection_cursors WHERE session_id = ?",
                &[session_id],
            )
            .await?;
        transaction
            .execute(
                "DELETE FROM session_dream_cursors WHERE session_id=?",
                &[session_id],
            )
            .await?;
        let usage_json = encode_json(&SessionUsage::default(), "session state")?;
        let cleared_at = cleared_at.to_string();
        let affected = transaction
            .execute(
                r#"
                UPDATE sessions
                SET legacy_title = ?, last_activity = ?, message_count = 0,
                    latest_turn_seq = 0, memory_processed_until_event_seq = 0,
                    history_generation = history_generation + 1,
                    usage_json = ?
                WHERE session_key = ?
                "#,
                &[
                    DEFAULT_SESSION_TITLE,
                    cleared_at.as_str(),
                    usage_json.as_str(),
                    session_id,
                ],
            )
            .await?;
        if affected == 0 {
            transaction.rollback().await?;
            return Ok(false);
        }
        transaction.commit().await?;
        Ok(true)
    }

    pub(super) async fn patch_session_record(
        &self,
        params: PatchSessionParams,
    ) -> TalosResult<Option<SessionRecord>> {
        let mut transaction = self.storage.begin_transaction().await?;
        let last_activity = params.last_activity.to_string();
        let conf_json = encode_json(&params.conf, "session state")?;
        let directory = params
            .current_directory
            .map(|path| path.display().to_string());
        let affected = transaction
            .execute(
                "UPDATE sessions SET conf_json = ?, current_directory = NULLIF(?, ''), last_activity = ? WHERE session_key = ?",
                &[
                    &conf_json,
                    directory.as_deref().unwrap_or_default(),
                    &last_activity,
                    &params.session_id,
                ],
            )
            .await?;
        if affected == 0 {
            transaction.rollback().await?;
            return Ok(None);
        }
        let record =
            Self::fetch_session_in_transaction(transaction.as_mut(), params.session_id.as_str())
                .await?;
        transaction.commit().await?;
        Ok(record)
    }
}
