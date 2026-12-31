use sqlx::SqliteConnection;
use talos_error::{TalosError, TalosResult};
use talos_storage::{encode_json, storage_error};

use super::route_schema::{
    cleanup_job_state_str, cleanup_reason_str, row_to_cleanup_job, row_to_route_binding,
    ClaimCleanupResult, CleanupJobState, CleanupReason, RouteBindingState, StoredCleanupJob,
    StoredRouteBinding, CLEANUP_JOB_COLUMNS, ROUTE_BINDING_COLUMNS,
};
use super::{is_unique_violation, ConnectionsStore};

impl ConnectionsStore {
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

    /// Record provider resource metadata for an abandoned in-flight create: inserts a new
    /// `abandoned_create` cleanup job, or updates an existing active cleanup job for the same
    /// `(node_id, revision)` with the newly discovered `tunnel_id` and merged `dns_record_ids`.
    pub async fn upsert_abandoned_create_cleanup_job(
        &self,
        job: &StoredCleanupJob,
    ) -> TalosResult<()> {
        let mut conn = self.pool.acquire().await.map_err(storage_error(
            "acquire connection for abandoned create cleanup",
        ))?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(storage_error("begin abandoned create cleanup transaction"))?;

        let result = upsert_abandoned_create_tx(&mut conn, job).await;
        match result {
            Ok(()) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(storage_error("commit abandoned create cleanup transaction"))?;
                Ok(())
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    pub async fn fence_and_enqueue_unlink_cleanup(
        &self,
        owner_user_id: &str,
        node_id: &str,
        job_id: &str,
        now: i64,
    ) -> TalosResult<Option<StoredRouteBinding>> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(storage_error("acquire connection for unlink fence"))?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(storage_error("begin unlink fence transaction"))?;

        match fence_and_enqueue_unlink_tx(&mut conn, owner_user_id, node_id, job_id, now).await {
            Ok(binding) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(storage_error("commit unlink fence transaction"))?;
                Ok(binding)
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    pub async fn claim_cleanup_job(
        &self,
        job_id: &str,
        has_live_demand: bool,
        next_state: CleanupJobState,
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

        match claim_cleanup_job_tx(&mut conn, job_id, has_live_demand, next_state, now).await {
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
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(storage_error("acquire connection for drain abort"))?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(storage_error("begin drain abort transaction"))?;

        let affected = match sqlx::query(
            "UPDATE computer_route_cleanup_jobs SET \
                state = 'cancelled', \
                last_error = 'host reported active work on drain recheck', \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ? AND allocation_id = ? \
               AND state = 'draining_host'",
        )
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .bind(revision as i64)
        .bind(allocation_id)
        .execute(&mut *conn)
        .await
        {
            Ok(res) => res.rows_affected(),
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(storage_error("cancel draining_host job on live work")(err));
            }
        };

        if affected > 0 {
            if let Err(err) = sqlx::query(
                "UPDATE computer_route_bindings SET \
                    state = 'ready', \
                    activity_generation = MAX(activity_generation, ?), \
                    active_work_count = ?, \
                    last_activity_at = ?, \
                    reopen_requested = 0, \
                    updated_at = ? \
                 WHERE node_id = ? AND owner_user_id = ? AND revision = ? AND state = 'draining'",
            )
            .bind(activity_generation as i64)
            .bind(remaining_work as i64)
            .bind(now)
            .bind(now)
            .bind(node_id)
            .bind(owner_user_id)
            .bind(revision as i64)
            .execute(&mut *conn)
            .await
            {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(storage_error("restore binding on drain abort")(err));
            }
        }

        sqlx::query("COMMIT")
            .execute(&mut *conn)
            .await
            .map_err(storage_error("commit drain abort transaction"))?;
        Ok(affected > 0)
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
             WHERE state IN ('pending', 'claimed', 'deleting_provider') \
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

async fn complete_and_retire_tx(
    conn: &mut SqliteConnection,
    job_id: &str,
    node_id: &str,
    owner_user_id: &str,
    revision: u64,
    now: i64,
) -> TalosResult<bool> {
    sqlx::query(
        "UPDATE computer_route_cleanup_jobs SET \
            state = 'completed', dns_records_json = '[]', last_error = NULL, updated_at = ? \
         WHERE job_id = ?",
    )
    .bind(now)
    .bind(job_id)
    .execute(&mut *conn)
    .await
    .map_err(storage_error("complete cleanup job"))?;

    let reopen_rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT b.reopen_requested, j.reason \
         FROM computer_route_bindings b \
         JOIN computer_route_cleanup_jobs j ON j.job_id = ? \
         WHERE b.node_id = ? AND b.owner_user_id = ? AND b.revision = ?",
    )
    .bind(job_id)
    .bind(node_id)
    .bind(owner_user_id)
    .bind(revision as i64)
    .fetch_all(&mut *conn)
    .await
    .map_err(storage_error("read reopen flag on retire"))?;
    let reopen_requested = reopen_rows
        .first()
        .is_some_and(|(flag, reason)| *flag != 0 && reason != "unlinked");

    sqlx::query(
        "UPDATE computer_route_bindings SET \
            state = 'retired', tunnel_id = NULL, hostname = NULL, dns_records_json = '[]', \
            connector_incarnation = NULL, disconnected_since = NULL, pending_work_count = 0, \
            active_work_count = 0, update_handoff_until = NULL, reopen_requested = 0, \
            updated_at = ? \
         WHERE node_id = ? AND owner_user_id = ? AND revision = ?",
    )
    .bind(now)
    .bind(node_id)
    .bind(owner_user_id)
    .bind(revision as i64)
    .execute(&mut *conn)
    .await
    .map_err(storage_error("retire route binding"))?;

    Ok(reopen_requested)
}

async fn fence_and_enqueue_unlink_tx(
    conn: &mut SqliteConnection,
    owner_user_id: &str,
    node_id: &str,
    job_id: &str,
    now: i64,
) -> TalosResult<Option<StoredRouteBinding>> {
    let row = sqlx::query(&format!(
        "SELECT {ROUTE_BINDING_COLUMNS} FROM computer_route_bindings \
         WHERE node_id = ? AND owner_user_id = ? AND state <> 'retired'"
    ))
    .bind(node_id)
    .bind(owner_user_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error("read binding for unlink fence"))?;
    let Some(binding) = row.as_ref().map(row_to_route_binding).transpose()? else {
        return Ok(None);
    };

    let updated_rows = sqlx::query(&format!(
        "UPDATE computer_route_bindings SET state = 'draining', reopen_requested = 0, updated_at = ? \
         WHERE node_id = ? AND owner_user_id = ? AND revision = ? \
         RETURNING {ROUTE_BINDING_COLUMNS}"
    ))
    .bind(now)
    .bind(node_id)
    .bind(owner_user_id)
    .bind(binding.revision as i64)
    .fetch_all(&mut *conn)
    .await
    .map_err(storage_error("fence route binding on unlink"))?;

    let fenced = updated_rows
        .into_iter()
        .next()
        .as_ref()
        .map(row_to_route_binding)
        .transpose()?;

    let dns_json = encode_json(&binding.dns_record_ids, "unlink DNS records")?;
    let upgraded = sqlx::query(
        "UPDATE computer_route_cleanup_jobs SET \
            reason = 'unlinked', state = 'deleting_provider', \
            tunnel_id = COALESCE(?, tunnel_id), dns_records_json = ?, \
            next_retry_at = ?, updated_at = ? \
         WHERE node_id = ? AND revision = ? AND state NOT IN ('completed', 'cancelled')",
    )
    .bind(binding.tunnel_id.as_deref())
    .bind(&dns_json)
    .bind(now)
    .bind(now)
    .bind(node_id)
    .bind(binding.revision as i64)
    .execute(&mut *conn)
    .await
    .map_err(storage_error("upgrade cleanup job for unlink"))?;

    if upgraded.rows_affected() == 0 {
        sqlx::query(
            "INSERT INTO computer_route_cleanup_jobs \
             (job_id, node_id, owner_user_id, revision, allocation_id, allocation_name, \
              tunnel_id, dns_records_json, reason, state, cutoff_at, attempts, next_retry_at, \
              last_error, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'unlinked', 'deleting_provider', ?, 0, ?, NULL, ?, ?)",
        )
        .bind(job_id)
        .bind(&binding.node_id)
        .bind(&binding.owner_user_id)
        .bind(binding.revision as i64)
        .bind(&binding.allocation_id)
        .bind(&binding.allocation_name)
        .bind(binding.tunnel_id.as_deref())
        .bind(dns_json)
        .bind(now)
        .bind(now)
        .bind(now)
        .bind(now)
        .execute(&mut *conn)
        .await
        .map_err(storage_error("insert unlink cleanup job"))?;
    }

    Ok(fenced)
}

async fn claim_cleanup_job_tx(
    conn: &mut SqliteConnection,
    job_id: &str,
    has_live_demand: bool,
    next_state: CleanupJobState,
    now: i64,
) -> TalosResult<ClaimCleanupResult> {
    let job_row = sqlx::query(&format!(
        "SELECT {CLEANUP_JOB_COLUMNS} FROM computer_route_cleanup_jobs WHERE job_id = ?"
    ))
    .bind(job_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error("read cleanup job for claim"))?;
    let Some(job) = job_row.as_ref().map(row_to_cleanup_job).transpose()? else {
        return Ok(ClaimCleanupResult::NotPending);
    };
    if job.state != CleanupJobState::Pending {
        return Ok(ClaimCleanupResult::NotPending);
    }

    let binding_row = sqlx::query(&format!(
        "SELECT {ROUTE_BINDING_COLUMNS} FROM computer_route_bindings WHERE node_id = ?"
    ))
    .bind(&job.node_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error("read binding for cleanup claim"))?;
    let Some(binding) = binding_row.as_ref().map(row_to_route_binding).transpose()? else {
        cancel_job_on(conn, job_id, "binding absent", now).await?;
        return Ok(ClaimCleanupResult::CancelledStale);
    };

    if binding.owner_user_id != job.owner_user_id
        || binding.revision != job.revision
        || binding.allocation_id != job.allocation_id
        || binding.state == RouteBindingState::Retired
    {
        cancel_job_on(conn, job_id, "stale generation or owner mismatch", now).await?;
        return Ok(ClaimCleanupResult::CancelledStale);
    }

    let host_returned = matches!(
        job.reason,
        CleanupReason::DisconnectedTimeout | CleanupReason::NeverConnectedTimeout
    ) && binding.state == RouteBindingState::Ready
        && binding.disconnected_since.is_none();
    if host_returned {
        cancel_job_on(conn, job_id, "host returned before claim", now).await?;
        return Ok(ClaimCleanupResult::CancelledHostReturned);
    }

    if job.reason != CleanupReason::Unlinked
        && (has_live_demand
            || binding.pending_work_count > 0
            || binding.active_work_count > 0
            || binding
                .update_handoff_until
                .is_some_and(|until| until > now)
                && job.reason != CleanupReason::PlannedShutdown
            || job.reason == CleanupReason::IdleExperiment
                && binding
                    .last_activity_at
                    .is_some_and(|at| at > job.created_at))
    {
        cancel_job_on(conn, job_id, "live Tunnel work or demand present", now).await?;
        return Ok(ClaimCleanupResult::CancelledLiveWork);
    }

    sqlx::query(
        "UPDATE computer_route_bindings SET state = 'draining', updated_at = ? \
         WHERE node_id = ? AND owner_user_id = ? AND revision = ?",
    )
    .bind(now)
    .bind(&binding.node_id)
    .bind(&binding.owner_user_id)
    .bind(binding.revision as i64)
    .execute(&mut *conn)
    .await
    .map_err(storage_error("transition binding to draining on claim"))?;

    let dns_json = encode_json(&binding.dns_record_ids, "claimed cleanup DNS records")?;
    let rows = sqlx::query(&format!(
        "UPDATE computer_route_cleanup_jobs SET \
            state = ?, tunnel_id = COALESCE(?, tunnel_id), dns_records_json = ?, updated_at = ? \
         WHERE job_id = ? AND state = 'pending' \
         RETURNING {CLEANUP_JOB_COLUMNS}"
    ))
    .bind(cleanup_job_state_str(next_state))
    .bind(binding.tunnel_id.as_deref())
    .bind(dns_json)
    .bind(now)
    .bind(job_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(storage_error("claim cleanup job"))?;

    let claimed = rows
        .into_iter()
        .next()
        .as_ref()
        .ok_or_else(|| TalosError::internal("Claimed cleanup job missing."))
        .and_then(row_to_cleanup_job)?;
    Ok(ClaimCleanupResult::Claimed(Box::new(claimed)))
}

async fn cancel_job_on(
    conn: &mut SqliteConnection,
    job_id: &str,
    note: &str,
    now: i64,
) -> TalosResult<()> {
    sqlx::query(
        "UPDATE computer_route_cleanup_jobs SET state = 'cancelled', last_error = ?, updated_at = ? \
         WHERE job_id = ?",
    )
    .bind(note)
    .bind(now)
    .bind(job_id)
    .execute(&mut *conn)
    .await
    .map_err(storage_error("cancel cleanup job"))?;
    Ok(())
}

async fn upsert_abandoned_create_tx(
    conn: &mut SqliteConnection,
    job: &StoredCleanupJob,
) -> TalosResult<()> {
    let existing = sqlx::query(&format!(
        "SELECT {CLEANUP_JOB_COLUMNS} FROM computer_route_cleanup_jobs \
         WHERE node_id = ? AND revision = ? AND state NOT IN ('completed', 'cancelled')"
    ))
    .bind(&job.node_id)
    .bind(job.revision as i64)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error(
        "read active cleanup job for abandoned create",
    ))?;

    if let Some(row) = existing {
        let mut active = row_to_cleanup_job(&row)?;
        for id in &job.dns_record_ids {
            if !active.dns_record_ids.contains(id) {
                active.dns_record_ids.push(id.clone());
            }
        }
        let dns_json = encode_json(&active.dns_record_ids, "merged cleanup DNS records")?;
        sqlx::query(
            "UPDATE computer_route_cleanup_jobs SET \
                tunnel_id = COALESCE(?, tunnel_id), \
                dns_records_json = ?, \
                state = 'deleting_provider', \
                next_retry_at = ?, \
                updated_at = ? \
             WHERE job_id = ?",
        )
        .bind(job.tunnel_id.as_deref())
        .bind(dns_json)
        .bind(job.updated_at)
        .bind(job.updated_at)
        .bind(&active.job_id)
        .execute(&mut *conn)
        .await
        .map_err(storage_error(
            "update active cleanup job for abandoned create",
        ))?;
        return Ok(());
    }

    let dns_json = encode_json(&job.dns_record_ids, "abandoned create DNS records")?;
    sqlx::query(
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
    .execute(&mut *conn)
    .await
    .map_err(storage_error("insert abandoned create cleanup job"))?;
    Ok(())
}
