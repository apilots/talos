use super::*;

pub(super) async fn complete_and_retire_tx(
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

    if job_id.is_empty() {
        sqlx::query(
            "UPDATE computer_route_bindings SET \
                state = 'retired', tunnel_id = NULL, hostname = NULL, dns_records_json = '[]', \
                connector_incarnation = NULL, disconnected_since = NULL, pending_work_count = 0, \
                active_work_count = 0, update_handoff_until = NULL, reopen_requested = 0, \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ? \
               AND state = 'provisioning' \
               AND NOT EXISTS ( \
                   SELECT 1 FROM computer_route_cleanup_jobs \
                   WHERE node_id = ? AND revision = ? \
                     AND state NOT IN ('completed', 'cancelled') \
               )",
        )
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .bind(revision as i64)
        .bind(node_id)
        .bind(revision as i64)
        .execute(&mut *conn)
        .await
        .map_err(storage_error("retire empty provisioning route binding"))?;
    } else {
        sqlx::query(
            "UPDATE computer_route_bindings SET \
                state = 'retired', tunnel_id = NULL, hostname = NULL, dns_records_json = '[]', \
                connector_incarnation = NULL, disconnected_since = NULL, pending_work_count = 0, \
                active_work_count = 0, update_handoff_until = NULL, reopen_requested = 0, \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ? \
               AND state = 'draining'",
        )
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .bind(revision as i64)
        .execute(&mut *conn)
        .await
        .map_err(storage_error("retire route binding"))?;
    }

    Ok(reopen_requested)
}

pub(in crate::store) async fn fence_and_enqueue_unlink_tx(
    conn: &mut SqliteConnection,
    owner_user_id: &str,
    node_id: &str,
    job_id: &str,
    now: i64,
    initial_next_retry_at: i64,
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

    let has_commands_table: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'computer_connector_commands')",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(storage_error("check connector commands table on unlink"))?;
    if has_commands_table {
        sqlx::query(
            "UPDATE computer_connector_commands SET \
                epoch = epoch + 1, \
                retired_through = MAX(retired_through, ?), \
                stopped = CASE WHEN allocation_id = ? THEN stopped ELSE 0 END \
             WHERE node_id = ? AND epoch < 9223372036854775807",
        )
        .bind(binding.revision as i64)
        .bind(&binding.allocation_id)
        .bind(&binding.node_id)
        .execute(&mut *conn)
        .await
        .map_err(storage_error("fence connector command on unlink"))?;
    }

    let existing_row = sqlx::query(&format!(
        "SELECT {CLEANUP_JOB_COLUMNS} FROM computer_route_cleanup_jobs \
         WHERE node_id = ? AND revision = ? AND state NOT IN ('completed', 'cancelled')"
    ))
    .bind(node_id)
    .bind(binding.revision as i64)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error("read active cleanup job on unlink"))?;

    if let Some(row) = existing_row {
        let mut active = row_to_cleanup_job(&row)?;
        for id in &binding.dns_record_ids {
            if !active.dns_record_ids.contains(id) {
                active.dns_record_ids.push(id.clone());
            }
        }
        let dns_json = encode_json(&active.dns_record_ids, "unlink merged DNS records")?;
        let (next_state, next_attempts, next_retry_at) = if active.reason == CleanupReason::Unlinked
        {
            (active.state, active.attempts, active.next_retry_at)
        } else {
            // Escalating a prior non-unlinked cleanup job (including stuck or backed-off
            // jobs) to forced unlink grants one bounded retry budget and schedules immediate
            // execution; repeated identical unlinks preserve state, attempts, and backoff.
            (
                CleanupJobState::DeletingProvider,
                0,
                active.next_retry_at.min(initial_next_retry_at),
            )
        };
        sqlx::query(
            "UPDATE computer_route_cleanup_jobs SET \
                reason = 'unlinked', \
                state = ?, \
                tunnel_id = COALESCE(tunnel_id, ?), \
                dns_records_json = ?, \
                attempts = ?, \
                next_retry_at = ?, \
                updated_at = ? \
             WHERE job_id = ? AND state NOT IN ('completed', 'cancelled')",
        )
        .bind(cleanup_job_state_str(next_state))
        .bind(binding.tunnel_id.as_deref())
        .bind(dns_json)
        .bind(i64::from(next_attempts))
        .bind(next_retry_at)
        .bind(now)
        .bind(&active.job_id)
        .execute(&mut *conn)
        .await
        .map_err(storage_error("upgrade cleanup job for unlink"))?;
    } else {
        let dns_json = encode_json(&binding.dns_record_ids, "unlink DNS records")?;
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
        .bind(initial_next_retry_at)
        .bind(now)
        .bind(now)
        .execute(&mut *conn)
        .await
        .map_err(storage_error("insert unlink cleanup job"))?;
    }

    Ok(fenced)
}

pub(super) async fn reconcile_revoked_node_bindings_tx(
    conn: &mut SqliteConnection,
    limit: usize,
    now: i64,
) -> TalosResult<Vec<StoredRouteBinding>> {
    let limit = limit.max(1) as i64;
    let targets: Vec<(String, String)> = sqlx::query_as(
        "SELECT b.owner_user_id, b.node_id \
         FROM computer_route_bindings b \
         JOIN agent_nodes n ON n.node_id = b.node_id AND n.owner_user_id = b.owner_user_id \
         WHERE n.revoked <> 0 \
           AND b.state <> 'retired' \
           AND ( \
               b.state <> 'draining' \
               OR b.reopen_requested <> 0 \
               OR NOT EXISTS ( \
                   SELECT 1 FROM computer_route_cleanup_jobs j \
                   WHERE j.node_id = b.node_id \
                     AND j.revision = b.revision \
                     AND j.reason = 'unlinked' \
                     AND j.state NOT IN ('completed', 'cancelled') \
               ) \
           ) \
         ORDER BY b.node_id ASC \
         LIMIT ?",
    )
    .bind(limit)
    .fetch_all(&mut *conn)
    .await
    .map_err(storage_error("list revoked nodes needing unlink cleanup"))?;

    let mut fenced = Vec::with_capacity(targets.len());
    for (owner_user_id, node_id) in targets {
        let job_id = format!("cln-{}", uuid::Uuid::new_v4().simple());
        if let Some(binding) =
            fence_and_enqueue_unlink_tx(conn, &owner_user_id, &node_id, &job_id, now, now).await?
        {
            fenced.push(binding);
        }
    }
    Ok(fenced)
}

pub(super) async fn claim_cleanup_job_tx(
    conn: &mut SqliteConnection,
    job_id: &str,
    has_live_demand: bool,
    next_state: CleanupJobState,
    next_retry_at: i64,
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

    let offline_cleanup = matches!(
        job.reason,
        CleanupReason::DisconnectedTimeout | CleanupReason::NeverConnectedTimeout
    );
    // Registration and this claim both hold the SQLite writer. A Host that
    // returned after the scan need not have published readiness yet.
    let host_returned = offline_cleanup && (
        (binding.state == RouteBindingState::Ready && binding.disconnected_since.is_none())
        || binding.disconnected_since.is_some_and(|at| at > job.created_at)
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM agent_nodes WHERE node_id=? AND owner_user_id=?
                AND revoked=0 AND status='enabled' AND lease_token_hash IS NOT NULL AND lease_expires_at>?)"
        ).bind(&job.node_id).bind(&job.owner_user_id).bind(now)
        .fetch_one(&mut *conn).await.map_err(storage_error("verify offline lease on cleanup claim"))?
    );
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
            state = ?, tunnel_id = COALESCE(?, tunnel_id), dns_records_json = ?, \
            next_retry_at = ?, updated_at = ? \
         WHERE job_id = ? AND state = 'pending' \
         RETURNING {CLEANUP_JOB_COLUMNS}"
    ))
    .bind(cleanup_job_state_str(next_state))
    .bind(binding.tunnel_id.as_deref())
    .bind(dns_json)
    .bind(next_retry_at)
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

pub(super) async fn recover_expired_draining_host_job_tx(
    conn: &mut SqliteConnection,
    job_id: &str,
    authority_retains: bool,
    retry_defer_secs: i64,
    now: i64,
) -> TalosResult<RecoverDrainingResult> {
    let job_row = sqlx::query(&format!(
        "SELECT {CLEANUP_JOB_COLUMNS} FROM computer_route_cleanup_jobs WHERE job_id = ?"
    ))
    .bind(job_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error("read draining_host job for recovery"))?;
    let Some(mut job) = job_row.as_ref().map(row_to_cleanup_job).transpose()? else {
        return Ok(RecoverDrainingResult::NotDueOrNotDraining);
    };
    if job.state != CleanupJobState::DrainingHost || job.next_retry_at > now {
        return Ok(RecoverDrainingResult::NotDueOrNotDraining);
    }

    let binding_row = sqlx::query(&format!(
        "SELECT {ROUTE_BINDING_COLUMNS} FROM computer_route_bindings WHERE node_id = ?"
    ))
    .bind(&job.node_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error("read binding for draining_host recovery"))?;
    let Some(binding) = binding_row.as_ref().map(row_to_route_binding).transpose()? else {
        cancel_job_on(conn, job_id, "binding absent on drain recovery", now).await?;
        return Ok(RecoverDrainingResult::CancelledStale);
    };
    if binding.owner_user_id != job.owner_user_id
        || binding.revision != job.revision
        || binding.allocation_id != job.allocation_id
        || binding.state != RouteBindingState::Draining
    {
        cancel_job_on(
            conn,
            job_id,
            "stale generation, owner, or state on drain recovery",
            now,
        )
        .await?;
        return Ok(RecoverDrainingResult::CancelledStale);
    }

    let node_row: Option<(String, i64, String, bool, Option<i64>)> = sqlx::query_as(
        "SELECT owner_user_id, revoked, status, lease_token_hash IS NOT NULL, lease_expires_at \
         FROM agent_nodes WHERE node_id = ?",
    )
    .bind(&job.node_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error("read Computer lease for drain recovery"))?;

    let mut upgraded_unlinked = false;
    if let Some((node_owner, revoked, status, has_lease_token, lease_expires_at)) = node_row {
        if node_owner != job.owner_user_id {
            cancel_job_on(conn, job_id, "owner mismatch on drain recovery", now).await?;
            return Ok(RecoverDrainingResult::CancelledStale);
        }
        if revoked != 0 {
            upgraded_unlinked = true;
        } else if status == "enabled"
            && has_lease_token
            && lease_expires_at.is_some_and(|exp| exp > now)
        {
            let defer_until = lease_expires_at.unwrap_or(now).max(now.saturating_add(1));
            sqlx::query(
                "UPDATE computer_route_cleanup_jobs SET next_retry_at = ?, updated_at = ? \
                 WHERE job_id = ? AND state = 'draining_host'",
            )
            .bind(defer_until)
            .bind(now)
            .bind(job_id)
            .execute(&mut *conn)
            .await
            .map_err(storage_error("defer draining_host job while lease live"))?;
            return Ok(RecoverDrainingResult::DeferredLeaseLive);
        }
    }

    if !upgraded_unlinked {
        if job.reason != CleanupReason::PlannedShutdown
            && binding
                .update_handoff_until
                .is_some_and(|until| until > now)
        {
            let defer_until = binding
                .update_handoff_until
                .unwrap_or(now)
                .max(now.saturating_add(1));
            sqlx::query(
                "UPDATE computer_route_cleanup_jobs SET next_retry_at = ?, updated_at = ? \
                 WHERE job_id = ? AND state = 'draining_host'",
            )
            .bind(defer_until)
            .bind(now)
            .bind(job_id)
            .execute(&mut *conn)
            .await
            .map_err(storage_error("defer draining_host job for update handoff"))?;
            return Ok(RecoverDrainingResult::DeferredLiveWork);
        }
        if authority_retains || binding.pending_work_count > 0 || binding.active_work_count > 0 {
            let defer_until = now.saturating_add(retry_defer_secs.max(1));
            sqlx::query(
                "UPDATE computer_route_cleanup_jobs SET next_retry_at = ?, updated_at = ? \
                 WHERE job_id = ? AND state = 'draining_host'",
            )
            .bind(defer_until)
            .bind(now)
            .bind(job_id)
            .execute(&mut *conn)
            .await
            .map_err(storage_error("defer draining_host job while work live"))?;
            return Ok(RecoverDrainingResult::DeferredLiveWork);
        }
    } else {
        sqlx::query(
            "UPDATE computer_route_bindings SET reopen_requested = 0, updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ?",
        )
        .bind(now)
        .bind(&binding.node_id)
        .bind(&binding.owner_user_id)
        .bind(binding.revision as i64)
        .execute(&mut *conn)
        .await
        .map_err(storage_error("clear reopen on revoked drain recovery"))?;
    }

    sqlx::query(
        "UPDATE computer_connector_commands SET \
            epoch = epoch + 1, \
            retired_through = MAX(retired_through, ?), \
            stopped = CASE WHEN allocation_id = ? THEN stopped ELSE 0 END \
         WHERE node_id = ? AND epoch < 9223372036854775807",
    )
    .bind(binding.revision as i64)
    .bind(&binding.allocation_id)
    .bind(&binding.node_id)
    .execute(&mut *conn)
    .await
    .map_err(storage_error("fence connector command on drain recovery"))?;

    for id in &binding.dns_record_ids {
        if !job.dns_record_ids.contains(id) {
            job.dns_record_ids.push(id.clone());
        }
    }
    let dns_json = encode_json(&job.dns_record_ids, "recovered drain cleanup DNS records")?;
    let next_reason = if upgraded_unlinked {
        CleanupReason::Unlinked
    } else {
        job.reason
    };
    let note = if upgraded_unlinked {
        "computer revoked during host drain; fenced for forced deletion"
    } else {
        "host drain deadline expired after lease expiry; fenced for provider deletion"
    };

    let rows = sqlx::query(&format!(
        "UPDATE computer_route_cleanup_jobs SET \
            reason = ?, \
            state = 'deleting_provider', \
            tunnel_id = COALESCE(?, tunnel_id), \
            dns_records_json = ?, \
            next_retry_at = ?, \
            last_error = ?, \
            updated_at = ? \
         WHERE job_id = ? AND state = 'draining_host' AND next_retry_at <= ? \
         RETURNING {CLEANUP_JOB_COLUMNS}"
    ))
    .bind(cleanup_reason_str(next_reason))
    .bind(binding.tunnel_id.as_deref())
    .bind(dns_json)
    .bind(now)
    .bind(note)
    .bind(now)
    .bind(job_id)
    .bind(now)
    .fetch_all(&mut *conn)
    .await
    .map_err(storage_error("advance expired draining_host job"))?;

    let Some(updated) = rows
        .into_iter()
        .next()
        .as_ref()
        .map(row_to_cleanup_job)
        .transpose()?
    else {
        return Ok(RecoverDrainingResult::NotDueOrNotDraining);
    };
    Ok(RecoverDrainingResult::TransitionedToDeleting(Box::new(
        updated,
    )))
}

pub(super) async fn cancel_job_on(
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

pub(super) async fn upsert_abandoned_create_tx(
    conn: &mut SqliteConnection,
    job: &StoredCleanupJob,
) -> TalosResult<bool> {
    let mut merged_tunnel_id = job.tunnel_id.clone();
    let mut merged_dns = job.dns_record_ids.clone();

    let binding_row = sqlx::query(&format!(
        "SELECT {ROUTE_BINDING_COLUMNS} FROM computer_route_bindings WHERE node_id = ?"
    ))
    .bind(&job.node_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error("read binding for abandoned create cleanup"))?;

    if let Some(binding) = binding_row.as_ref().map(row_to_route_binding).transpose()? {
        if binding.revision == job.revision {
            if binding.owner_user_id != job.owner_user_id
                || binding.allocation_id != job.allocation_id
            {
                return Ok(false);
            }
            match binding.state {
                RouteBindingState::Starting | RouteBindingState::Ready => {
                    return Ok(false);
                }
                RouteBindingState::Provisioning | RouteBindingState::Draining => {
                    if let (Some(existing_tid), Some(new_tid)) =
                        (binding.tunnel_id.as_deref(), merged_tunnel_id.as_deref())
                    {
                        if existing_tid != new_tid {
                            return Ok(false);
                        }
                    }
                    if merged_tunnel_id.is_none() {
                        merged_tunnel_id = binding.tunnel_id.clone();
                    }
                    let mut binding_dns = binding.dns_record_ids.clone();
                    for id in &merged_dns {
                        if !binding_dns.contains(id) {
                            binding_dns.push(id.clone());
                        }
                    }
                    merged_dns = binding_dns.clone();
                    let binding_dns_json =
                        encode_json(&binding_dns, "fenced abandoned create DNS records")?;
                    if binding.state == RouteBindingState::Provisioning {
                        let fenced = sqlx::query(
                            "UPDATE computer_route_bindings SET \
                                state = 'draining', \
                                tunnel_id = COALESCE(tunnel_id, ?), \
                                dns_records_json = ?, \
                                reopen_requested = 0, \
                                updated_at = ? \
                             WHERE node_id = ? AND owner_user_id = ? AND revision = ? \
                               AND allocation_id = ? AND state = 'provisioning'",
                        )
                        .bind(merged_tunnel_id.as_deref())
                        .bind(&binding_dns_json)
                        .bind(job.updated_at)
                        .bind(&job.node_id)
                        .bind(&job.owner_user_id)
                        .bind(job.revision as i64)
                        .bind(&job.allocation_id)
                        .execute(&mut *conn)
                        .await
                        .map_err(storage_error(
                            "fence provisioning binding on abandoned create",
                        ))?;
                        if fenced.rows_affected() != 1 {
                            return Ok(false);
                        }
                    } else {
                        sqlx::query(
                            "UPDATE computer_route_bindings SET \
                                tunnel_id = COALESCE(tunnel_id, ?), \
                                dns_records_json = ?, \
                                updated_at = ? \
                             WHERE node_id = ? AND owner_user_id = ? AND revision = ? \
                               AND allocation_id = ? AND state = 'draining'",
                        )
                        .bind(merged_tunnel_id.as_deref())
                        .bind(&binding_dns_json)
                        .bind(job.updated_at)
                        .bind(&job.node_id)
                        .bind(&job.owner_user_id)
                        .bind(job.revision as i64)
                        .bind(&job.allocation_id)
                        .execute(&mut *conn)
                        .await
                        .map_err(storage_error(
                            "backfill draining binding on abandoned create",
                        ))?;
                    }
                }
                RouteBindingState::Retired => {
                    if merged_tunnel_id.is_none() && merged_dns.is_empty() {
                        return Ok(false);
                    }
                }
            }
        }
    }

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
        if active.owner_user_id != job.owner_user_id || active.allocation_id != job.allocation_id {
            return Ok(false);
        }
        if let (Some(active_tid), Some(new_tid)) =
            (active.tunnel_id.as_deref(), merged_tunnel_id.as_deref())
        {
            if active_tid != new_tid {
                return Ok(false);
            }
        }
        for id in &merged_dns {
            if !active.dns_record_ids.contains(id) {
                active.dns_record_ids.push(id.clone());
            }
        }
        let dns_json = encode_json(&active.dns_record_ids, "merged cleanup DNS records")?;
        let (next_state, next_retry_at) = match active.state {
            CleanupJobState::Stuck => (CleanupJobState::Stuck, active.next_retry_at),
            CleanupJobState::DeletingProvider
            | CleanupJobState::Claimed
            | CleanupJobState::DrainingHost => (active.state, active.next_retry_at),
            CleanupJobState::Pending => (
                CleanupJobState::DeletingProvider,
                active.next_retry_at.max(job.next_retry_at),
            ),
            CleanupJobState::Completed | CleanupJobState::Cancelled => return Ok(false),
        };
        sqlx::query(
            "UPDATE computer_route_cleanup_jobs SET \
                tunnel_id = COALESCE(tunnel_id, ?), \
                dns_records_json = ?, \
                state = ?, \
                next_retry_at = ?, \
                updated_at = ? \
             WHERE job_id = ? AND state NOT IN ('completed', 'cancelled')",
        )
        .bind(merged_tunnel_id.as_deref())
        .bind(dns_json)
        .bind(cleanup_job_state_str(next_state))
        .bind(next_retry_at)
        .bind(job.updated_at)
        .bind(&active.job_id)
        .execute(&mut *conn)
        .await
        .map_err(storage_error(
            "update active cleanup job for abandoned create",
        ))?;
        return Ok(true);
    }

    let dns_json = encode_json(&merged_dns, "abandoned create DNS records")?;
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
    .bind(merged_tunnel_id.as_deref())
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
    Ok(true)
}
