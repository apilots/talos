//! Durable Worker-local checkout ownership and operation receipts.
use super::{database_error, decode, encode, SqliteExecutionStore};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{GitPlacementNotice, SessionWorktreeBinding, WorktreeRequest, WorktreeResult};

#[derive(serde::Serialize, serde::Deserialize)]
pub struct WorktreeRemoval {
    pub binding: SessionWorktreeBinding,
    pub branch: String,
}

pub struct WorktreeOperationRecord {
    pub source: SessionWorktreeBinding,
    pub removal: Option<WorktreeRemoval>,
    pub git_operation_id: String,
    pub notice: GitPlacementNotice,
    pub result: Option<WorktreeResult>,
}

#[derive(sqlx::FromRow)]
struct WorktreeOperationRow {
    user_id: String,
    request_json: String,
    git_operation_id: String,
    notice_json: String,
    result_json: Option<String>,
    source_json: String,
    removal_json: Option<String>,
}

impl SqliteExecutionStore {
    /// Lock checkout mutations across all Workers using this database.
    pub fn lock_worktree_mutations(&self) -> TalosResult<talos_fs::FileLock> {
        use talos_fs::FileSystem;
        talos_fs::std_fs().with_file_lock(&self.worktree_lock)
    }

    pub async fn worktree_binding(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> TalosResult<Option<SessionWorktreeBinding>> {
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT user_id,binding_json FROM worktree_bindings WHERE session_id=?")
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(database_error)?;
        row.map(|(owner, raw)| {
            if owner != user_id {
                return Err(TalosError::authorization_denied());
            }
            decode(&raw)
        })
        .transpose()
    }

    /// Release only this user's claim; never touch the checkout or Git registration.
    pub async fn unbind_worktree(&self, user_id: &str, session_id: &str) -> TalosResult<()> {
        sqlx::query("DELETE FROM worktree_bindings WHERE session_id=? AND user_id=?")
            .bind(session_id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(database_error)?;
        Ok(())
    }

    pub async fn worktree_owner(&self, checkout: &str) -> TalosResult<Option<String>> {
        sqlx::query_scalar("SELECT session_id FROM worktree_bindings WHERE checkout_root=?")
            .bind(checkout)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)
    }

    pub async fn claim_worktree(
        &self,
        user_id: &str,
        session_id: &str,
        binding: &SessionWorktreeBinding,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        write_binding(&mut tx, user_id, session_id, binding).await?;
        tx.commit().await.map_err(database_error)
    }

    /// Read the first command of each current invocation through its owning schema.
    pub async fn active_worktree_contexts(&self) -> TalosResult<Vec<agent_protocol::AgentContext>> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT a.request_json FROM sessions s JOIN turn_admissions a
             ON a.session_id=s.session_key AND a.turn_id=s.active_turn_id AND a.generation=s.generation
             WHERE a.first_offset=(SELECT MIN(first_offset) FROM turn_admissions
               WHERE session_id=s.session_key AND turn_id=s.active_turn_id AND generation=s.generation)",
        ).fetch_all(&self.pool).await.map_err(database_error)?;
        rows.into_iter()
            .filter_map(
                |raw| match decode::<agent_protocol::AgentExecutionCommand>(&raw) {
                    Ok(agent_protocol::AgentExecutionCommand::Run { params }) => {
                        Some(Ok(params.context))
                    }
                    Ok(agent_protocol::AgentExecutionCommand::Compaction { context }) => {
                        Some(Ok(*context))
                    }
                    Ok(agent_protocol::AgentExecutionCommand::Input { .. }) => None,
                    Err(error) => Some(Err(error)),
                },
            )
            .collect()
    }

    pub async fn worktree_operation(
        &self,
        user_id: &str,
        request: &WorktreeRequest,
    ) -> TalosResult<Option<WorktreeOperationRecord>> {
        let row: Option<WorktreeOperationRow> = sqlx::query_as(
            "SELECT user_id,request_json,git_operation_id,notice_json,result_json,source_json,removal_json FROM worktree_operations
             WHERE session_id=? AND turn_id=? AND operation_id=?",
        ).bind(&request.session_id).bind(turn_id(request)).bind(&request.operation_id).fetch_optional(&self.pool).await.map_err(database_error)?;
        row.map(|row| {
            if row.user_id != user_id {
                return Err(TalosError::authorization_denied());
            }
            let original: WorktreeRequest = decode(&row.request_json)?;
            if original.command != request.command || original.caller != request.caller {
                return Err(TalosError::new(
                    ErrorCode::IdempotencyConflict,
                    "This worktree operation already has different input.",
                ));
            }
            Ok(WorktreeOperationRecord {
                source: decode(&row.source_json)?,
                removal: row.removal_json.as_deref().map(decode).transpose()?,
                git_operation_id: row.git_operation_id,
                notice: decode(&row.notice_json)?,
                result: row.result_json.map(|raw| decode(&raw)).transpose()?,
            })
        })
        .transpose()
    }

    pub async fn begin_worktree_operation(
        &self,
        user_id: &str,
        request: &WorktreeRequest,
        record: &WorktreeOperationRecord,
    ) -> TalosResult<()> {
        sqlx::query("INSERT INTO worktree_operations(session_id,turn_id,operation_id,user_id,request_json,git_operation_id,notice_json,source_json,removal_json)
                    VALUES(?,?,?,?,?,?,?,?,?)")
            .bind(&request.session_id).bind(turn_id(request)).bind(&request.operation_id).bind(user_id)
            .bind(encode(request)?).bind(&record.git_operation_id).bind(encode(&record.notice)?)
            .bind(encode(&record.source)?).bind(record.removal.as_ref().map(encode).transpose()?)
            .execute(&self.pool).await.map_err(database_error)?;
        Ok(())
    }

    /// Commit the new checkout and the successful receipt in one transaction.
    pub async fn finish_worktree_operation(
        &self,
        user_id: &str,
        request: &WorktreeRequest,
        notice: &GitPlacementNotice,
        result: Option<&WorktreeResult>,
    ) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        // Acquire the write lock before reading Session state. A deferred SQLite
        // transaction cannot upgrade its read snapshot after another writer commits.
        sqlx::query(
            "UPDATE worktree_operations SET notice_json=?,result_json=?
             WHERE session_id=? AND turn_id=? AND operation_id=? AND user_id=?",
        )
        .bind(encode(notice)?)
        .bind(result.map(encode).transpose()?)
        .bind(&request.session_id)
        .bind(turn_id(request))
        .bind(&request.operation_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        let retired: i64 = sqlx::query_scalar(
            "SELECT COALESCE((SELECT retired FROM sessions WHERE session_key=? AND binding_json IS NOT NULL),0)",
        )
        .bind(&request.session_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        if retired != 0 {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "This Session has been retired.",
            ));
        }
        if let Some(binding) = result.and_then(|result| result.binding.as_ref()) {
            write_binding(&mut tx, user_id, &request.session_id, binding).await?;
        }
        tx.commit().await.map_err(database_error)
    }
}

fn turn_id(request: &WorktreeRequest) -> &str {
    request
        .caller
        .as_ref()
        .map_or(&request.operation_id, |caller| &caller.turn_id)
}

async fn write_binding(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    user_id: &str,
    session_id: &str,
    binding: &SessionWorktreeBinding,
) -> TalosResult<()> {
    let affected = sqlx::query(
        "INSERT INTO worktree_bindings(session_id,user_id,checkout_root,binding_json)
                 VALUES(?,?,?,?) ON CONFLICT(session_id) DO UPDATE SET
                 checkout_root=excluded.checkout_root,binding_json=excluded.binding_json
                 WHERE worktree_bindings.user_id=excluded.user_id",
    )
    .bind(session_id)
    .bind(user_id)
    .bind(binding.checkout_root.to_string_lossy().as_ref())
    .bind(encode(binding)?)
    .execute(&mut **tx)
    .await
    .map_err(|error| {
        if error
            .as_database_error()
            .is_some_and(|error| error.is_unique_violation())
        {
            TalosError::new(
                ErrorCode::Conflict,
                "Another Session already owns this worktree.",
            )
        } else {
            database_error(error)
        }
    })?
    .rows_affected();
    if affected != 1 {
        return Err(TalosError::authorization_denied());
    }
    Ok(())
}
