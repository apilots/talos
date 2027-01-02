mod transactions;
use sqlx::SqliteConnection;
use talos_error::{TalosError, TalosResult};
use talos_storage::{encode_json, storage_error};
pub(super) use transactions::fence_and_enqueue_unlink_tx;
use transactions::*;

use super::route_schema::{
    cleanup_job_state_str, cleanup_reason_str, row_to_cleanup_job, row_to_route_binding,
    ClaimCleanupResult, CleanupJobState, CleanupReason, RecoverDrainingResult, RouteBindingState,
    StoredCleanupJob, StoredRouteBinding, CLEANUP_JOB_COLUMNS, ROUTE_BINDING_COLUMNS,
};
use super::{is_unique_violation, ConnectionsStore};

impl ConnectionsStore {
    // SQLx 0.7 starts deferred SQLite transactions. Reserve the writer before
    // reading state to avoid a read-to-write upgrade race. The empty update
    // changes no rows. Dropping the transaction queues rollback on cancellation.
    pub(super) async fn begin_route_mutation(
        &self,
    ) -> TalosResult<sqlx::Transaction<'_, sqlx::Sqlite>> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(storage_error("begin route mutation"))?;
        sqlx::query("UPDATE computer_route_bindings SET revision = revision WHERE 0")
            .execute(&mut *tx)
            .await
            .map_err(storage_error("reserve route writer"))?;
        Ok(tx)
    }

    /// A crashed Host cannot report its own disconnect. Only retire its work
    /// snapshot after the durable lease has expired. A renewed lease wins the race.
    pub(crate) async fn observe_expired_binding(
        &self,
        binding: &StoredRouteBinding,
        now: i64,
    ) -> TalosResult<bool> {
        let updated = sqlx::query(
            "UPDATE computer_route_bindings SET
                disconnected_since=COALESCE(disconnected_since, ?),
                pending_work_count=0, active_work_count=0, updated_at=?
             WHERE node_id=? AND owner_user_id=? AND revision=? AND allocation_id=?
               AND state IN ('starting','ready','draining') AND recovery_capable=1
               AND EXISTS (SELECT 1 FROM agent_nodes n WHERE n.node_id=computer_route_bindings.node_id
                   AND n.owner_user_id=computer_route_bindings.owner_user_id AND n.revoked=0
                   AND (n.lease_token_hash IS NULL OR COALESCE(n.lease_expires_at,0)<=?))",
        ).bind(now).bind(now).bind(&binding.node_id).bind(&binding.owner_user_id)
            .bind(binding.revision as i64).bind(&binding.allocation_id).bind(now)
            .execute(&self.pool).await.map_err(storage_error("observe expired Host lease"))?;
        Ok(updated.rows_affected() == 1)
    }

    /// Only a planned, uncommitted drain can preserve existing admissions.
    /// Revocation, unlink and provider deletion always take precedence.
    pub(crate) async fn awaiting_planned_drain(
        &self,
        node: &str,
        revision: u64,
    ) -> TalosResult<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM computer_route_cleanup_jobs
            WHERE node_id=? AND revision=? AND state='draining_host'
            AND reason IN ('planned_shutdown','idle_experiment'))",
        )
        .bind(node)
        .bind(revision as i64)
        .fetch_one(&self.pool)
        .await
        .map_err(storage_error("check active planned drain"))
    }

    pub async fn enqueue_cleanup_job(&self, job: &StoredCleanupJob) -> TalosResult<bool> {
        let dns_json = encode_json(&job.dns_record_ids, "cleanup DNS records")?;
        let result = sqlx::query(
            "INSERT INTO computer_route_cleanup_jobs \
             (job_id, node_id, owner_user_id, revision, allocation_id, allocation_name, \
              tunnel_id, dns_records_json, reason, state, cutoff_at, attempts, next_retry_at, \
              last_error, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&job.job_id)
        .bind(&job.node_id)
        .bind(&job.owner_user_id)
        .bind(job.revision as i64)
        .bind(&job.allocation_id)
        .bind(&job.allocation_name)
        .bind(job.tunnel_id.as_deref())
        .bind(dns_json)
        .bind(cleanup_reason_str(job.reason))
        .bind(cleanup_job_state_str(job.state))
        .bind(job.cutoff_at)
        .bind(i64::from(job.attempts))
        .bind(job.next_retry_at)
        .bind(job.last_error.as_deref())
        .bind(job.created_at)
        .bind(job.updated_at)
        .execute(&self.pool)
        .await;

        match result {
            Ok(_) => Ok(true),
            Err(err) if is_unique_violation(&err) => Ok(false),
            Err(err) => Err(storage_error("enqueue cleanup job")(err)),
        }
    }

    /// Record provider resource metadata for an abandoned in-flight create: atomically fences
    /// a matching `provisioning` binding to `draining` and inserts a new `abandoned_create`
    /// cleanup job, or merges metadata into an existing active cleanup job for the exact
    /// `(node_id, owner_user_id, revision, allocation_id)` while preserving retry deadlines and
    /// terminal `stuck` state.
    pub async fn upsert_abandoned_create_cleanup_job(
        &self,
        job: &StoredCleanupJob,
    ) -> TalosResult<bool> {
        let mut conn = self.begin_route_mutation().await?;
        let value = upsert_abandoned_create_tx(&mut conn, job).await?;
        conn.commit()
            .await
            .map_err(storage_error("commit abandoned create cleanup transaction"))?;
        Ok(value)
    }

    pub async fn fence_and_enqueue_unlink_cleanup(
        &self,
        owner_user_id: &str,
        node_id: &str,
        job_id: &str,
        now: i64,
    ) -> TalosResult<Option<StoredRouteBinding>> {
        let mut conn = self.begin_route_mutation().await?;
        let value =
            fence_and_enqueue_unlink_tx(&mut conn, owner_user_id, node_id, job_id, now, now)
                .await?;
        conn.commit()
            .await
            .map_err(storage_error("commit unlink fence transaction"))?;
        Ok(value)
    }

    /// Reconcile any revoked `agent_nodes` that still have a non-retired route binding without
    /// an active forced `unlinked` cleanup job. Idempotent and owner-fenced.
    pub async fn reconcile_revoked_node_bindings(
        &self,
        limit: usize,
        now: i64,
    ) -> TalosResult<Vec<StoredRouteBinding>> {
        let mut conn = self.begin_route_mutation().await?;
        let value = reconcile_revoked_node_bindings_tx(&mut conn, limit, now).await?;
        conn.commit()
            .await
            .map_err(storage_error("commit revoked node reconciliation"))?;
        Ok(value)
    }

    pub async fn get_cleanup_job(&self, job_id: &str) -> TalosResult<Option<StoredCleanupJob>> {
        let row = sqlx::query(&format!(
            "SELECT {CLEANUP_JOB_COLUMNS} FROM computer_route_cleanup_jobs WHERE job_id = ?"
        ))
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error("read cleanup job by id"))?;
        row.as_ref().map(row_to_cleanup_job).transpose()
    }

    pub async fn cancel_cleanup_job(
        &self,
        job_id: &str,
        note: &str,
        now: i64,
    ) -> TalosResult<bool> {
        let result = sqlx::query(
            "UPDATE computer_route_cleanup_jobs SET state = 'cancelled', last_error = ?, updated_at = ? \
             WHERE job_id = ? AND state NOT IN ('completed', 'cancelled', 'stuck')",
        )
        .bind(note)
        .bind(now)
        .bind(job_id)
        .execute(&self.pool)
        .await
        .map_err(storage_error("cancel cleanup job"))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn get_active_cleanup_job(
        &self,
        node_id: &str,
        revision: u64,
    ) -> TalosResult<Option<StoredCleanupJob>> {
        let row = sqlx::query(&format!(
            "SELECT {CLEANUP_JOB_COLUMNS} FROM computer_route_cleanup_jobs \
             WHERE node_id = ? AND revision = ? AND state NOT IN ('completed', 'cancelled')"
        ))
        .bind(node_id)
        .bind(revision as i64)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error("read active cleanup job"))?;
        row.as_ref().map(row_to_cleanup_job).transpose()
    }

    pub async fn claim_cleanup_job(
        &self,
        job_id: &str,
        has_live_demand: bool,
        next_state: CleanupJobState,
        next_retry_at: i64,
        now: i64,
    ) -> TalosResult<ClaimCleanupResult> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(storage_error("acquire connection for cleanup claim"))?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(storage_error("begin cleanup claim transaction"))?;

        match claim_cleanup_job_tx(
            &mut conn,
            job_id,
            has_live_demand,
            next_state,
            next_retry_at,
            now,
        )
        .await
        {
            Ok(res) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(storage_error("commit cleanup claim transaction"))?;
                Ok(res)
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    pub async fn recover_expired_draining_host_job(
        &self,
        job_id: &str,
        authority_retains: bool,
        retry_defer_secs: i64,
        now: i64,
    ) -> TalosResult<RecoverDrainingResult> {
        let mut conn = self.begin_route_mutation().await?;
        let value = recover_expired_draining_host_job_tx(
            &mut conn,
            job_id,
            authority_retains,
            retry_defer_secs,
            now,
        )
        .await?;
        conn.commit()
            .await
            .map_err(storage_error("commit draining host recovery transaction"))?;
        Ok(value)
    }

    pub async fn advance_cleanup_job_after_drain_ack(
        &self,
        owner_user_id: &str,
        node_id: &str,
        revision: u64,
        allocation_id: &str,
        now: i64,
    ) -> TalosResult<bool> {
        let result = sqlx::query(
            "UPDATE computer_route_cleanup_jobs SET \
                state = 'deleting_provider', \
                next_retry_at = ?, \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ? AND allocation_id = ? \
               AND state = 'draining_host'",
        )
        .bind(now)
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .bind(revision as i64)
        .bind(allocation_id)
        .execute(&self.pool)
        .await
        .map_err(storage_error("advance cleanup job after drain ack"))?;
        Ok(result.rows_affected() > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn abort_planned_drain_on_live_work(
        &self,
        owner_user_id: &str,
        node_id: &str,
        revision: u64,
        allocation_id: &str,
        activity_generation: u64,
        remaining_work: u64,
        now: i64,
    ) -> TalosResult<bool> {
        self.abort_drain(
            owner_user_id,
            node_id,
            revision,
            allocation_id,
            Some((activity_generation, remaining_work)),
            now,
        )
        .await
    }

    /// A replacement Host has no listener on which to acknowledge its predecessor's drain.
    /// Restart the same allocation without claiming readiness or fabricating a zero-work ACK.
    pub(crate) async fn restart_idle_drain(
        &self,
        binding: &StoredRouteBinding,
        now: i64,
    ) -> TalosResult<bool> {
        self.abort_drain(
            &binding.owner_user_id,
            &binding.node_id,
            binding.revision,
            &binding.allocation_id,
            None,
            now,
        )
        .await
    }

    async fn abort_drain(
        &self,
        owner: &str,
        node: &str,
        revision: u64,
        allocation: &str,
        live_work: Option<(u64, u64)>,
        now: i64,
    ) -> TalosResult<bool> {
        let mut tx = self.begin_route_mutation().await?;
        let cancelled = sqlx::query(
            "UPDATE computer_route_cleanup_jobs SET state='cancelled', updated_at=?, last_error=?
             WHERE node_id=? AND owner_user_id=? AND revision=? AND allocation_id=?
               AND state='draining_host'
               AND (reason='idle_experiment' OR (reason='planned_shutdown' AND ?))",
        )
        .bind(now)
        .bind(if live_work.is_some() {
            "host reported live work"
        } else {
            "host replaced during idle drain"
        })
        .bind(node)
        .bind(owner)
        .bind(revision as i64)
        .bind(allocation)
        .bind(live_work.is_some())
        .execute(&mut *tx)
        .await
        .map_err(storage_error("cancel planned drain"))?;
        if cancelled.rows_affected() != 1 {
            return Ok(false);
        }
        let restored = sqlx::query(
            "UPDATE computer_route_bindings SET state=?,
                activity_generation=MAX(activity_generation, ?),
                active_work_count=COALESCE(?, active_work_count),
                last_activity_at=?, reopen_requested=0, updated_at=?
             WHERE node_id=? AND owner_user_id=? AND revision=? AND allocation_id=? AND state='draining'",
        )
        .bind(if live_work.is_some() { "ready" } else { "starting" })
        .bind(live_work.map_or(0, |(generation, _)| generation as i64))
        .bind(live_work.map(|(_, remaining)| remaining as i64))
        .bind(now).bind(now).bind(node).bind(owner).bind(revision as i64).bind(allocation)
        .execute(&mut *tx).await.map_err(storage_error("restore binding on drain abort"))?;
        if restored.rows_affected() != 1 {
            return Ok(false);
        }
        tx.commit()
            .await
            .map_err(storage_error("commit drain abort"))?;
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_cleanup_job_progress(
        &self,
        job_id: &str,
        tunnel_id: Option<&str>,
        dns_record_ids: &[String],
        state: CleanupJobState,
        attempts: u32,
        next_retry_at: i64,
        last_error: Option<&str>,
        now: i64,
    ) -> TalosResult<bool> {
        let dns_json = encode_json(dns_record_ids, "cleanup DNS records")?;
        let result = sqlx::query(
            "UPDATE computer_route_cleanup_jobs SET \
                tunnel_id = COALESCE(?, tunnel_id), \
                dns_records_json = ?, \
                state = ?, \
                attempts = ?, \
                next_retry_at = ?, \
                last_error = ?, \
                updated_at = ? \
             WHERE job_id = ? AND state NOT IN ('completed', 'cancelled')",
        )
        .bind(tunnel_id)
        .bind(dns_json)
        .bind(cleanup_job_state_str(state))
        .bind(i64::from(attempts))
        .bind(next_retry_at)
        .bind(last_error)
        .bind(now)
        .bind(job_id)
        .execute(&self.pool)
        .await
        .map_err(storage_error("update cleanup job progress"))?;
        Ok(result.rows_affected() > 0)
    }

    /// Atomically mark a cleanup job completed and retire the matching binding revision.
    /// Returns `true` if `reopen_requested` was set on the retired binding.
    pub async fn complete_cleanup_job_and_retire_binding(
        &self,
        job_id: &str,
        node_id: &str,
        owner_user_id: &str,
        revision: u64,
        now: i64,
    ) -> TalosResult<bool> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(storage_error("acquire connection for cleanup completion"))?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(storage_error("begin cleanup completion transaction"))?;

        let result =
            complete_and_retire_tx(&mut conn, job_id, node_id, owner_user_id, revision, now).await;
        match result {
            Ok(reopen) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(storage_error("commit cleanup completion transaction"))?;
                Ok(reopen)
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    pub async fn list_due_cleanup_jobs(
        &self,
        now: i64,
        limit: usize,
    ) -> TalosResult<Vec<StoredCleanupJob>> {
        let limit = limit.max(1) as i64;
        let rows = sqlx::query(&format!(
            "SELECT {CLEANUP_JOB_COLUMNS} FROM computer_route_cleanup_jobs \
             WHERE state IN ('pending', 'claimed', 'draining_host', 'deleting_provider') \
               AND next_retry_at <= ? \
             ORDER BY next_retry_at ASC, created_at ASC LIMIT ?"
        ))
        .bind(now)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error("list due cleanup jobs"))?;
        rows.iter().map(row_to_cleanup_job).collect()
    }

    pub async fn list_active_cleanup_jobs(
        &self,
        limit: usize,
    ) -> TalosResult<Vec<StoredCleanupJob>> {
        let limit = limit.max(1) as i64;
        let rows = sqlx::query(&format!(
            "SELECT {CLEANUP_JOB_COLUMNS} FROM computer_route_cleanup_jobs \
             WHERE state NOT IN ('completed', 'cancelled') \
             ORDER BY created_at ASC LIMIT ?"
        ))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error("list active cleanup jobs"))?;
        rows.iter().map(row_to_cleanup_job).collect()
    }
}
