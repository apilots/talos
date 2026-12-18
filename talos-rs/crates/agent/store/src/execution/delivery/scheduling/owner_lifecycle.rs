//! Product queue owner lifecycle: durable monotonic epochs, per-owner priority markers,
//! isolated unresolved state, reconciliation, release, and dead-owner pruning.

use std::collections::BTreeSet;

use agent_protocol::{SessionQueueOwnerReconcile, SessionQueuePriorityUpdate};
use sqlx::{Sqlite, Transaction};
use talos_error::{ErrorCode, TalosError, TalosResult};

use crate::execution::{database_error, WorkerExecutionStore};

/// Snapshot of a Session's Worker-owned queue priority state for one owner (for diagnostics & tests).
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSessionQueuePriorityState {
    pub session_id: String,
    pub generation: u64,
    pub owner_id: String,
    pub owner_epoch: u64,
    pub owner_revision: u64,
    pub pending_user_count: u32,
    pub queue_held: bool,
    pub unresolved: bool,
}

impl WorkerExecutionStore {
    /// Allocate a durable, globally monotonic epoch for one live queue producer without
    /// invalidating any other live owner.
    pub async fn claim_session_queue_owner(&self, owner_id: &str) -> TalosResult<u64> {
        validate_owner_id(owner_id)?;
        let now = chrono::Utc::now().timestamp();
        let mut tx = self.pool.begin().await.map_err(database_error)?;

        let next_epoch: i64 = sqlx::query_scalar(
            "INSERT INTO session_queue_epoch_seq(singleton, last_epoch)
             VALUES (1, 1)
             ON CONFLICT(singleton) DO UPDATE SET last_epoch = last_epoch + 1
             RETURNING last_epoch",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;

        let existing: Option<(i64,)> =
            sqlx::query_as("SELECT unresolved FROM session_queue_owners WHERE owner_id = ?")
                .bind(owner_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database_error)?;

        match existing {
            Some(_) => {
                sqlx::query(
                    "UPDATE session_queue_owners
                     SET owner_epoch = ?, last_revision = 0, updated_at = ?
                     WHERE owner_id = ?",
                )
                .bind(next_epoch)
                .bind(now)
                .bind(owner_id)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            }
            None => {
                sqlx::query(
                    "INSERT INTO session_queue_owners(owner_id, owner_epoch, unresolved, last_revision, updated_at)
                     VALUES (?, ?, 0, 0, ?)",
                )
                .bind(owner_id)
                .bind(next_epoch)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            }
        }

        tx.commit().await.map_err(database_error)?;
        u64::try_from(next_epoch)
            .map_err(|_| TalosError::internal("Allocated queue owner epoch is negative."))
    }

    /// Publish pending User input count or queue hold for one Session generation under a claimed
    /// owner epoch and strictly increasing revision. Returns `Ok(true)` when a previously blocked
    /// Session became completely unblocked across all owners.
    pub async fn publish_session_queue_priority(
        &self,
        update: &SessionQueuePriorityUpdate,
    ) -> TalosResult<bool> {
        validate_owner_id(&update.owner_id)?;
        let update_epoch = validate_positive_u64(update.owner_epoch, "owner_epoch")?;
        let update_rev = validate_positive_u64(update.revision, "revision")?;
        if update.session_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session queue priority update requires a non-empty session_id.",
            ));
        }
        let update_gen = i64::try_from(update.generation).map_err(|_| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Session generation is out of range.",
            )
        })?;

        let now = chrono::Utc::now().timestamp();
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        reserve_queue_owner_writer(&mut tx).await?;

        let owner_row: Option<(i64, i64, i64)> = sqlx::query_as(
            "SELECT owner_epoch, unresolved, last_revision
             FROM session_queue_owners
             WHERE owner_id = ?",
        )
        .bind(&update.owner_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;

        let Some((cur_epoch, cur_unresolved, cur_last_rev)) = owner_row else {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Queue owner must claim a Worker epoch before publishing priority.",
            ));
        };
        if cur_unresolved != 0 {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Queue ownership is unresolved; reconcile on reconnect before publishing priority.",
            ));
        }
        if update_epoch != cur_epoch {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Queue priority update carries a stale or invalid owner epoch.",
            ));
        }
        if update_rev <= cur_last_rev {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Queue priority update carries a stale revision.",
            ));
        }

        let session_row: Option<(i64, i64)> =
            sqlx::query_as("SELECT generation, retired FROM sessions WHERE session_id = ?")
                .bind(&update.session_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database_error)?;

        let Some((current_gen, retired)) = session_row else {
            tx.commit().await.map_err(database_error)?;
            return Ok(false);
        };
        if retired != 0 {
            tx.commit().await.map_err(database_error)?;
            return Ok(false);
        }

        let current_gen_u64 = u64::try_from(current_gen).map_err(|_| {
            TalosError::internal("Worker execution Session generation is negative.")
        })?;
        let was_blocked =
            is_automatic_admission_blocked_in_tx(&mut tx, &update.session_id, current_gen_u64)
                .await?;

        let prev_row: Option<(i64, i64)> = sqlx::query_as(
            "SELECT owner_epoch, owner_revision
             FROM session_queue_priority
             WHERE session_id = ? AND owner_id = ?",
        )
        .bind(&update.session_id)
        .bind(&update.owner_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;

        if let Some((prev_epoch, prev_rev)) = prev_row {
            if prev_epoch == update_epoch && update_rev <= prev_rev {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Queue priority update carries a stale revision for this Session.",
                ));
            }
        }

        let (stored_gen, stored_count, stored_held) = if current_gen != update_gen {
            if update.pending_user_count == 0 && !update.queue_held {
                (current_gen, 0i64, 0i64)
            } else {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Queue priority update targets a stale Session generation.",
                ));
            }
        } else {
            (
                update_gen,
                i64::from(update.pending_user_count),
                i64::from(update.queue_held),
            )
        };

        sqlx::query(
            "INSERT INTO session_queue_priority(
                session_id, owner_id, owner_epoch, owner_revision,
                generation, pending_user_count, queue_held, unresolved, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?)
             ON CONFLICT(session_id, owner_id) DO UPDATE SET
                owner_epoch = excluded.owner_epoch,
                owner_revision = excluded.owner_revision,
                generation = excluded.generation,
                pending_user_count = excluded.pending_user_count,
                queue_held = excluded.queue_held,
                unresolved = 0,
                updated_at = excluded.updated_at",
        )
        .bind(&update.session_id)
        .bind(&update.owner_id)
        .bind(update_epoch)
        .bind(update_rev)
        .bind(stored_gen)
        .bind(stored_count)
        .bind(stored_held)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;

        let blocked_now =
            is_automatic_admission_blocked_in_tx(&mut tx, &update.session_id, current_gen_u64)
                .await?;
        tx.commit().await.map_err(database_error)?;
        Ok(was_blocked && !blocked_now)
    }

    /// Mark a single queue owner unresolved (fail-closed for its own Sessions until that owner
    /// reconciles or is proven dead and pruned). Never wedges unrelated Sessions or other owners.
    pub async fn mark_queue_owner_unresolved(&self, owner_id: &str) -> TalosResult<()> {
        validate_owner_id(owner_id)?;
        let now = chrono::Utc::now().timestamp();
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        sqlx::query(
            "UPDATE session_queue_owners SET unresolved = 1, updated_at = ? WHERE owner_id = ?",
        )
        .bind(now)
        .bind(owner_id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        sqlx::query(
            "UPDATE session_queue_priority SET unresolved = 1, updated_at = ? WHERE owner_id = ?",
        )
        .bind(now)
        .bind(owner_id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(())
    }

    /// Clear abandoned queue owners during exclusive maintenance startup (when the OS runtime
    /// file lock proves no other Worker process is alive). Preserves `session_queue_epoch_seq`
    /// so epochs remain strictly monotonic across restarts.
    pub async fn clear_abandoned_queue_owners(&self) -> TalosResult<()> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        sqlx::query("DELETE FROM session_queue_priority")
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        sqlx::query("DELETE FROM session_queue_owners")
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(())
    }

    /// Reconcile ONE product owner's markers against its authoritative live snapshot without
    /// touching any other live owner's markers. Returns Sessions that became completely unblocked.
    pub async fn reconcile_session_queue_owner(
        &self,
        reconcile: &SessionQueueOwnerReconcile,
    ) -> TalosResult<Vec<String>> {
        validate_owner_id(&reconcile.owner_id)?;
        let reconcile_epoch = validate_positive_u64(reconcile.owner_epoch, "owner_epoch")?;
        let reconcile_rev = validate_positive_u64(reconcile.revision, "revision")?;
        let now = chrono::Utc::now().timestamp();
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        reserve_queue_owner_writer(&mut tx).await?;

        let owner_row: Option<(i64, i64)> = sqlx::query_as(
            "SELECT owner_epoch, last_revision
             FROM session_queue_owners
             WHERE owner_id = ?",
        )
        .bind(&reconcile.owner_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;

        let Some((cur_epoch, cur_last_rev)) = owner_row else {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Queue owner must claim a Worker epoch before reconciling.",
            ));
        };
        if reconcile_epoch != cur_epoch {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Queue owner reconciliation carries a stale or invalid owner epoch.",
            ));
        }
        if reconcile_rev <= cur_last_rev {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Queue owner reconciliation carries a stale revision.",
            ));
        }
        let max_row_rev: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(owner_revision)
             FROM session_queue_priority
             WHERE owner_id = ? AND owner_epoch = ?",
        )
        .bind(&reconcile.owner_id)
        .bind(reconcile_epoch)
        .fetch_one(&mut *tx)
        .await
        .map_err(database_error)?;
        if max_row_rev.is_some_and(|rev| reconcile_rev <= rev) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Queue owner reconciliation carries a stale revision.",
            ));
        }

        let mut candidates = collect_owner_blocked_sessions(&mut tx, &reconcile.owner_id).await?;

        sqlx::query(
            "UPDATE session_queue_owners
             SET unresolved = 0, last_revision = ?, updated_at = ?
             WHERE owner_id = ?",
        )
        .bind(reconcile_rev)
        .bind(now)
        .bind(&reconcile.owner_id)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;

        sqlx::query("DELETE FROM session_queue_priority WHERE owner_id = ?")
            .bind(&reconcile.owner_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;

        for entry in &reconcile.entries {
            if entry.session_id.trim().is_empty() {
                continue;
            }
            let entry_gen = i64::try_from(entry.generation).map_err(|_| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Session generation is out of range.",
                )
            })?;
            let session_row: Option<(i64, i64)> =
                sqlx::query_as("SELECT generation, retired FROM sessions WHERE session_id = ?")
                    .bind(&entry.session_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(database_error)?;
            let Some((current_gen, retired)) = session_row else {
                continue;
            };
            if retired != 0 || current_gen != entry_gen {
                continue;
            }
            sqlx::query(
                "INSERT INTO session_queue_priority(
                    session_id, owner_id, owner_epoch, owner_revision,
                    generation, pending_user_count, queue_held, unresolved, updated_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?)
                 ON CONFLICT(session_id, owner_id) DO UPDATE SET
                    owner_epoch = excluded.owner_epoch,
                    owner_revision = excluded.owner_revision,
                    generation = excluded.generation,
                    pending_user_count = excluded.pending_user_count,
                    queue_held = excluded.queue_held,
                    unresolved = 0,
                    updated_at = excluded.updated_at",
            )
            .bind(&entry.session_id)
            .bind(&reconcile.owner_id)
            .bind(reconcile_epoch)
            .bind(reconcile_rev)
            .bind(entry_gen)
            .bind(i64::from(entry.pending_user_count))
            .bind(i64::from(entry.queue_held))
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
            candidates.remove(&entry.session_id);
        }

        let unblocked = filter_unblocked_sessions(&mut tx, candidates).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(unblocked)
    }

    /// Release one live queue owner cleanly on shutdown. Rejects stale epochs so an old
    /// process or delayed shutdown cannot clear a newer epoch's markers.
    pub async fn release_session_queue_owner(
        &self,
        owner_id: &str,
        owner_epoch: u64,
    ) -> TalosResult<Vec<String>> {
        validate_owner_id(owner_id)?;
        let release_epoch = validate_positive_u64(owner_epoch, "owner_epoch")?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        reserve_queue_owner_writer(&mut tx).await?;

        let cur_epoch: Option<i64> =
            sqlx::query_scalar("SELECT owner_epoch FROM session_queue_owners WHERE owner_id = ?")
                .bind(owner_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database_error)?;

        let Some(cur_epoch) = cur_epoch else {
            tx.commit().await.map_err(database_error)?;
            return Ok(Vec::new());
        };
        if release_epoch != cur_epoch {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Queue owner release carries a stale or invalid owner epoch.",
            ));
        }

        let candidates = collect_owner_blocked_sessions(&mut tx, owner_id).await?;
        sqlx::query("DELETE FROM session_queue_priority WHERE owner_id = ?")
            .bind(owner_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        sqlx::query("DELETE FROM session_queue_owners WHERE owner_id = ?")
            .bind(owner_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;

        let unblocked = filter_unblocked_sessions(&mut tx, candidates).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(unblocked)
    }

    /// Prune queue owners whose OS process lease has been proven released (crashed sibling).
    pub async fn prune_dead_queue_owners(
        &self,
        dead_owner_ids: &[String],
    ) -> TalosResult<Vec<String>> {
        if dead_owner_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        reserve_queue_owner_writer(&mut tx).await?;
        let mut candidates = BTreeSet::new();
        for owner_id in dead_owner_ids {
            let exists: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM session_queue_owners WHERE owner_id = ?")
                    .bind(owner_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(database_error)?;
            if exists.is_none() {
                continue;
            }
            candidates.extend(collect_owner_blocked_sessions(&mut tx, owner_id).await?);
            sqlx::query("DELETE FROM session_queue_priority WHERE owner_id = ?")
                .bind(owner_id)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            sqlx::query("DELETE FROM session_queue_owners WHERE owner_id = ?")
                .bind(owner_id)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
        }
        let unblocked = filter_unblocked_sessions(&mut tx, candidates).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(unblocked)
    }

    /// Return all registered queue `owner_id`s so the Worker can check local OS liveness and
    /// prune crashed sibling owners even when they only block Loop/Goal without pending deliveries.
    pub async fn list_all_queue_owners(&self) -> TalosResult<Vec<String>> {
        sqlx::query_scalar("SELECT owner_id FROM session_queue_owners")
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)
    }

    #[cfg(test)]
    pub(crate) async fn session_queue_priority_state(
        &self,
        session_id: &str,
        owner_id: &str,
    ) -> TalosResult<Option<WorkerSessionQueuePriorityState>> {
        type QueuePriorityRow = (String, i64, String, i64, i64, i64, i64, i64);
        let row: Option<QueuePriorityRow> = sqlx::query_as(
            "SELECT session_id, generation, owner_id, owner_epoch, owner_revision,
                    pending_user_count, queue_held, unresolved
             FROM session_queue_priority
             WHERE session_id = ? AND owner_id = ?",
        )
        .bind(session_id)
        .bind(owner_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;

        row.map(
            |(
                session_id,
                generation,
                owner_id,
                owner_epoch,
                owner_revision,
                pending_user_count,
                queue_held,
                unresolved,
            )| {
                Ok(WorkerSessionQueuePriorityState {
                    session_id,
                    generation: u64::try_from(generation).unwrap_or(0),
                    owner_id,
                    owner_epoch: u64::try_from(owner_epoch).unwrap_or(0),
                    owner_revision: u64::try_from(owner_revision).unwrap_or(0),
                    pending_user_count: u32::try_from(pending_user_count).unwrap_or(0),
                    queue_held: queue_held != 0,
                    unresolved: unresolved != 0,
                })
            },
        )
        .transpose()
    }
}

/// Returns `true` when automatic admission (delivery or automation) must defer because an owner
/// holds an unresolved marker, pending User input, or queue hold for this specific Session.
/// An unresolved owner blocks only its own recorded Sessions and never globally wedges unrelated Sessions.
pub(in crate::execution) async fn is_automatic_admission_blocked_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    generation: u64,
) -> TalosResult<bool> {
    let blocked: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM session_queue_priority
            WHERE session_id = ?
              AND (
                  unresolved != 0
                  OR (generation = ? AND (pending_user_count > 0 OR queue_held != 0))
              )
        )",
    )
    .bind(session_id)
    .bind(generation as i64)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    Ok(blocked)
}

async fn collect_owner_blocked_sessions(
    tx: &mut Transaction<'_, Sqlite>,
    owner_id: &str,
) -> TalosResult<BTreeSet<String>> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT session_id
         FROM session_queue_priority
         WHERE owner_id = ?
           AND (pending_user_count > 0 OR queue_held != 0 OR unresolved != 0)",
    )
    .bind(owner_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(database_error)?;
    Ok(rows.into_iter().collect())
}

async fn filter_unblocked_sessions(
    tx: &mut Transaction<'_, Sqlite>,
    candidates: BTreeSet<String>,
) -> TalosResult<Vec<String>> {
    let mut unblocked = Vec::new();
    for session_id in candidates {
        let row: Option<(i64, i64)> =
            sqlx::query_as("SELECT generation, retired FROM sessions WHERE session_id = ?")
                .bind(&session_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(database_error)?;
        let Some((generation, retired)) = row else {
            continue;
        };
        if retired != 0 {
            continue;
        }
        let generation = u64::try_from(generation).map_err(|_| {
            TalosError::internal("Worker execution Session generation is negative.")
        })?;
        if !is_automatic_admission_blocked_in_tx(tx, &session_id, generation).await? {
            unblocked.push(session_id);
        }
    }
    Ok(unblocked)
}

fn validate_owner_id(owner_id: &str) -> TalosResult<()> {
    if owner_id.trim().is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Queue priority owner_id cannot be empty.",
        ));
    }
    Ok(())
}

fn validate_positive_u64(value: u64, field: &str) -> TalosResult<i64> {
    if value == 0 {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!("Queue priority {field} must be >= 1."),
        ));
    }
    i64::try_from(value).map_err(|_| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            format!("Queue priority {field} is out of range."),
        )
    })
}

/// Reserve SQLite's writer before reading owner state, avoiding deferred read-to-write
/// upgrades that return SQLITE_BUSY immediately under concurrent owner or drain writes.
async fn reserve_queue_owner_writer(tx: &mut Transaction<'_, Sqlite>) -> TalosResult<()> {
    sqlx::query("UPDATE session_queue_owners SET owner_epoch = owner_epoch WHERE 0")
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
    Ok(())
}
