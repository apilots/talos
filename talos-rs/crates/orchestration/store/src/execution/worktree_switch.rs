//! A pending switch owns the interval between a successful Turn and queue dispatch.
//! The envelope and the actual placement have distinct keys in worktree_operations.
use super::{database_error, decode, encode, SqliteExecutionStore};
use std::path::PathBuf;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{SessionWorktreeBinding, WorktreeSwitch, WorktreeSwitchStatus};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct PendingWorktreeSwitch {
    pub session: String,
    pub user: String,
    pub turn: String,
    pub operation: String,
    pub request: String,
    pub change: WorktreeSwitch,
    pub resume: bool,
    pub message: Option<String>,
    pub source: Option<(SessionWorktreeBinding, String)>,
    pub original: Option<SessionWorktreeBinding>,
    pub directory: Option<PathBuf>,
}

impl SqliteExecutionStore {
    pub async fn defer_switch(
        &self,
        p: &PendingWorktreeSwitch,
    ) -> TalosResult<WorktreeSwitchStatus> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let pending = WorktreeSwitchStatus {
            operation_id: p.operation.clone(),
            state: talos_types::WorktreeSwitchState::Pending,
            detail: None,
        };
        // The active Turn is compared in the same write that takes the slot.
        sqlx::query("INSERT INTO worktree_operations
          (session_id,turn_id,operation_id,user_id,request_json,git_operation_id,source_json,notice_json)
          SELECT session_key,active_turn_id,'switch:'||?,?,json_set(?, '$.message', (
              SELECT message_id FROM execution_events
              WHERE session_id=sessions.session_key AND turn_id=sessions.active_turn_id
                AND generation=sessions.generation AND event_kind='messageCompleted' AND message_role='user'
              ORDER BY sequence DESC LIMIT 1)),?,'null',? FROM sessions
          WHERE session_key=? AND active_turn_id=? AND NOT retired AND NOT read_only
          AND NOT EXISTS (SELECT 1 FROM worktree_operations WHERE session_id=? AND operation_id GLOB 'switch:*'
            AND (turn_id=? OR result_json IS NULL OR json_extract(request_json,'$.request')=?))")
          .bind(&p.operation).bind(&p.user).bind(encode(p)?).bind(&p.operation).bind(encode(&pending)?)
          .bind(&p.session).bind(&p.turn).bind(&p.session).bind(&p.turn).bind(&p.request)
          .execute(&mut *tx).await.map_err(database_error)?;
        let row:Option<(String,String)>=sqlx::query_as("SELECT request_json,COALESCE(result_json,notice_json) FROM worktree_operations
          WHERE session_id=? AND operation_id GLOB 'switch:*' AND (turn_id=? OR json_extract(request_json,'$.request')=?)
          ORDER BY (json_extract(request_json,'$.request')=?) DESC LIMIT 1")
          .bind(&p.session).bind(&p.turn).bind(&p.request).bind(&p.request).fetch_optional(&mut *tx).await.map_err(database_error)?;
        if let Some((raw, status)) = row {
            let saved: PendingWorktreeSwitch = decode(&raw)?;
            if saved.user == p.user
                && saved.turn == p.turn
                && saved.change == p.change
                && saved.resume == p.resume
            {
                if saved.resume && saved.message.is_none() {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "The original user message could not be verified.",
                    ));
                }
                tx.commit().await.map_err(database_error)?;
                return decode(&status);
            }
        }
        Err(TalosError::new(
            ErrorCode::Conflict,
            "A different switch is pending or the requesting Turn has ended.",
        ))
    }

    pub async fn switch_resumed(&self, p: &PendingWorktreeSwitch) -> TalosResult<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM turn_admissions
            WHERE session_id=? AND turn_id='turn_switch_'||?
            AND generation=(SELECT generation FROM sessions WHERE session_key=?))",
        )
        .bind(&p.session)
        .bind(&p.operation)
        .bind(&p.session)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)
    }

    pub async fn pending_switch(&self, id: &str) -> TalosResult<Option<PendingWorktreeSwitch>> {
        let raw:Option<String>=sqlx::query_scalar("SELECT request_json FROM worktree_operations WHERE session_id=? AND operation_id GLOB 'switch:*' AND result_json IS NULL")
        .bind(id).fetch_optional(&self.pool).await.map_err(database_error)?;
        raw.as_deref().map(decode).transpose()
    }

    pub async fn latest_switch(
        &self,
        id: &str,
        user: &str,
        operation: Option<&str>,
    ) -> TalosResult<Option<WorktreeSwitchStatus>> {
        let raw:Option<String>=sqlx::query_scalar("SELECT COALESCE(result_json,notice_json) FROM worktree_operations WHERE session_id=? AND user_id=? AND operation_id GLOB 'switch:*' AND (? IS NULL OR git_operation_id=?) ORDER BY rowid DESC LIMIT 1")
        .bind(id).bind(user).bind(operation).bind(operation).fetch_optional(&self.pool).await.map_err(database_error)?;
        raw.as_deref().map(decode).transpose()
    }

    pub async fn ready_switches(&self) -> TalosResult<Vec<String>> {
        sqlx::query_scalar("SELECT w.session_id FROM worktree_operations w JOIN sessions s ON s.session_key=w.session_id
          WHERE w.operation_id GLOB 'switch:*' AND w.result_json IS NULL AND s.active_turn_id IS NULL AND NOT s.retired")
          .fetch_all(&self.pool).await.map_err(database_error)
    }

    pub async fn finish_switch(
        &self,
        p: &PendingWorktreeSwitch,
        status: &WorktreeSwitchStatus,
    ) -> TalosResult<()> {
        sqlx::query("UPDATE worktree_operations SET result_json=? WHERE session_id=? AND operation_id='switch:'||? AND result_json IS NULL")
        .bind(encode(status)?).bind(&p.session).bind(&p.operation).execute(&self.pool).await.map_err(database_error)?;
        Ok(())
    }
}
