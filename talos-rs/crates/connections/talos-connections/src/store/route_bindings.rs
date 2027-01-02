use sqlx::SqliteConnection;
use talos_error::{TalosError, TalosResult};
use talos_storage::{encode_json, storage_error};

use super::route_schema::{
    row_to_route_binding, QuotaUsage, ReserveBindingInput, ReserveBindingResult, RouteBindingState,
    StoredRouteBinding, ROUTE_BINDING_COLUMNS,
};
use super::ConnectionsStore;

impl ConnectionsStore {
    pub async fn get_route_binding(
        &self,
        node_id: &str,
    ) -> TalosResult<Option<StoredRouteBinding>> {
        let row = sqlx::query(&format!(
            "SELECT {ROUTE_BINDING_COLUMNS} FROM computer_route_bindings WHERE node_id = ?"
        ))
        .bind(node_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error("read Computer route binding"))?;
        row.as_ref().map(row_to_route_binding).transpose()
    }

    pub async fn list_route_bindings_page(
        &self,
        after_node_id: Option<&str>,
        limit: usize,
    ) -> TalosResult<Vec<StoredRouteBinding>> {
        let limit = limit.max(1) as i64;
        let rows = sqlx::query(&format!(
            "SELECT {ROUTE_BINDING_COLUMNS} FROM computer_route_bindings \
             WHERE state <> 'retired' AND (? IS NULL OR node_id > ?) \
             ORDER BY node_id ASC LIMIT ?"
        ))
        .bind(after_node_id)
        .bind(after_node_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error("list Computer route bindings"))?;
        rows.iter().map(row_to_route_binding).collect()
    }

    pub async fn list_provisioning_bindings(
        &self,
        limit: usize,
    ) -> TalosResult<Vec<StoredRouteBinding>> {
        let limit = limit.max(1) as i64;
        let rows = sqlx::query(&format!(
            "SELECT {ROUTE_BINDING_COLUMNS} FROM computer_route_bindings \
             WHERE state = 'provisioning' ORDER BY created_at ASC, node_id ASC LIMIT ?"
        ))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error("list provisioning route bindings"))?;
        rows.iter().map(row_to_route_binding).collect()
    }

    /// Count currently occupied Tunnel slots across active bindings and non-terminal cleanup jobs,
    /// deduplicated by `(node_id, revision)`.
    pub async fn count_occupied_slots(&self, owner_user_id: &str) -> TalosResult<QuotaUsage> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(storage_error("acquire connection for quota count"))?;
        count_occupied_slots_on(&mut conn, owner_user_id).await
    }

    /// Atomically inspect existing binding, enforce owner fencing and quota limits, and persist a
    /// new `provisioning` revision if no active binding exists.
    pub async fn reserve_route_binding(
        &self,
        input: ReserveBindingInput<'_>,
    ) -> TalosResult<ReserveBindingResult> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(storage_error("acquire connection for route reservation"))?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(storage_error("begin route reservation transaction"))?;

        match reserve_route_binding_tx(&mut conn, &input).await {
            Ok(outcome) => {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(storage_error("commit route reservation transaction"))?;
                Ok(outcome)
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    pub async fn mark_route_binding_reopen_requested(
        &self,
        owner_user_id: &str,
        node_id: &str,
        revision: u64,
        now: i64,
    ) -> TalosResult<bool> {
        let result = sqlx::query(
            "UPDATE computer_route_bindings SET reopen_requested = 1, updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ? AND state = 'draining' \
               AND NOT EXISTS ( \
                   SELECT 1 FROM agent_nodes WHERE node_id = ? AND revoked <> 0 \
               ) \
               AND NOT EXISTS ( \
                   SELECT 1 FROM computer_route_cleanup_jobs \
                   WHERE node_id = ? AND revision = ? AND reason = 'unlinked' \
                     AND state NOT IN ('completed', 'cancelled') \
               )",
        )
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .bind(revision as i64)
        .bind(node_id)
        .bind(node_id)
        .bind(revision as i64)
        .execute(&self.pool)
        .await
        .map_err(storage_error("mark route binding reopen requested"))?;
        Ok(result.rows_affected() > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn complete_route_binding_provisioning(
        &self,
        owner_user_id: &str,
        node_id: &str,
        revision: u64,
        tunnel_id: &str,
        hostname: &str,
        dns_record_ids: &[String],
        now: i64,
    ) -> TalosResult<Option<StoredRouteBinding>> {
        let dns_json = encode_json(dns_record_ids, "route DNS records")?;
        let rows = sqlx::query(&format!(
            "UPDATE computer_route_bindings SET \
                state = 'starting', \
                tunnel_id = ?, \
                hostname = ?, \
                dns_records_json = ?, \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ? AND state = 'provisioning' \
               AND NOT EXISTS ( \
                   SELECT 1 FROM computer_route_cleanup_jobs \
                   WHERE node_id = ? AND revision = ? \
                     AND state NOT IN ('completed', 'cancelled') \
               ) \
             RETURNING {ROUTE_BINDING_COLUMNS}"
        ))
        .bind(tunnel_id)
        .bind(hostname)
        .bind(dns_json)
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .bind(revision as i64)
        .bind(node_id)
        .bind(revision as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error("complete route binding provisioning"))?;
        rows.into_iter()
            .next()
            .as_ref()
            .map(row_to_route_binding)
            .transpose()
    }

    pub async fn set_route_binding_recovery_capable(
        &self,
        owner_user_id: &str,
        node_id: &str,
        recovery_capable: bool,
        now: i64,
    ) -> TalosResult<bool> {
        let result = sqlx::query(
            "UPDATE computer_route_bindings SET recovery_capable = ?, updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND state <> 'retired'",
        )
        .bind(i64::from(recovery_capable))
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .execute(&self.pool)
        .await
        .map_err(storage_error("update route binding recovery capability"))?;
        Ok(result.rows_affected() > 0)
    }

    /// Publish Host readiness for an exact `(owner_user_id, node_id, revision, allocation_id)`
    /// and atomically cancel any unclaimed (`pending`) cleanup job for that revision.
    #[allow(clippy::too_many_arguments)]
    pub async fn publish_route_binding_readiness(
        &self,
        owner_user_id: &str,
        node_id: &str,
        revision: u64,
        allocation_id: &str,
        connector_incarnation: &str,
        recovery_capable: bool,
        now: i64,
    ) -> TalosResult<Option<StoredRouteBinding>> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(storage_error("acquire connection for readiness publish"))?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(storage_error("begin readiness publish transaction"))?;

        let rows = match sqlx::query(&format!(
            "UPDATE computer_route_bindings SET \
                state = 'ready', \
                activity_generation = CASE WHEN connector_incarnation IS ? THEN activity_generation ELSE 0 END, \
                last_activity_at = CASE WHEN connector_incarnation IS ? THEN last_activity_at ELSE ? END, \
                connector_incarnation = ?, \
                recovery_capable = ?, \
                last_connected_at = ?, \
                disconnected_since = NULL, \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ? AND allocation_id = ? \
               AND state IN ('starting', 'ready') \
             RETURNING {ROUTE_BINDING_COLUMNS}"
        ))
        .bind(connector_incarnation)
        .bind(connector_incarnation)
        .bind(now)
        .bind(connector_incarnation)
        .bind(i64::from(recovery_capable))
        .bind(now)
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .bind(revision as i64)
        .bind(allocation_id)
        .fetch_all(&mut *conn)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(storage_error("publish route binding readiness")(err));
            }
        };

        let updated = match rows
            .into_iter()
            .next()
            .as_ref()
            .map(row_to_route_binding)
            .transpose()
        {
            Ok(val) => val,
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(err);
            }
        };

        if updated.is_some() {
            if let Err(err) = sqlx::query(
                "UPDATE computer_route_cleanup_jobs SET state = 'cancelled', \
                 last_error = 'host reconnected before claim', updated_at = ? \
                 WHERE node_id = ? AND revision = ? AND state = 'pending'",
            )
            .bind(now)
            .bind(node_id)
            .bind(revision as i64)
            .execute(&mut *conn)
            .await
            {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(storage_error("cancel pending cleanup on host reconnect")(
                    err,
                ));
            }
        }

        sqlx::query("COMMIT")
            .execute(&mut *conn)
            .await
            .map_err(storage_error("commit readiness publish transaction"))?;
        Ok(updated)
    }

    pub async fn mark_route_binding_disconnected(
        &self,
        owner_user_id: &str,
        node_id: &str,
        revision: u64,
        now: i64,
    ) -> TalosResult<bool> {
        let result = sqlx::query(
            "UPDATE computer_route_bindings SET \
                disconnected_since = COALESCE(disconnected_since, ?), \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ? AND state = 'ready'",
        )
        .bind(now)
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .bind(revision as i64)
        .execute(&self.pool)
        .await
        .map_err(storage_error("mark route binding disconnected"))?;
        Ok(result.rows_affected() > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_route_binding_activity(
        &self,
        owner_user_id: &str,
        node_id: &str,
        revision: u64,
        activity_generation: u64,
        pending_work: u64,
        active_work: u64,
        now: i64,
    ) -> TalosResult<bool> {
        let has_work = pending_work > 0 || active_work > 0;
        let result = sqlx::query(
            "UPDATE computer_route_bindings SET \
                activity_generation = ?, \
                pending_work_count = ?, \
                active_work_count = ?, \
                last_activity_at = CASE WHEN ? OR pending_work_count > 0 OR active_work_count > 0 THEN ? ELSE COALESCE(last_activity_at, ?) END, \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ? \
               AND state IN ('starting', 'ready', 'draining') \
               AND activity_generation <= ?",
        )
        .bind(activity_generation as i64)
        .bind(pending_work as i64)
        .bind(active_work as i64)
        .bind(has_work)
        .bind(now)
        .bind(now)
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .bind(revision as i64)
        .bind(activity_generation as i64)
        .execute(&self.pool)
        .await
        .map_err(storage_error("update route binding activity"))?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn set_route_binding_update_handoff(
        &self,
        owner_user_id: &str,
        node_id: &str,
        revision: u64,
        handoff_until: i64,
        now: i64,
    ) -> TalosResult<bool> {
        let result = sqlx::query(
            "UPDATE computer_route_bindings SET update_handoff_until = ?, updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revision = ? \
               AND state IN ('starting', 'ready')",
        )
        .bind(handoff_until)
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .bind(revision as i64)
        .execute(&self.pool)
        .await
        .map_err(storage_error("set route binding update handoff"))?;
        Ok(result.rows_affected() > 0)
    }
}

async fn count_occupied_slots_on(
    conn: &mut SqliteConnection,
    owner_user_id: &str,
) -> TalosResult<QuotaUsage> {
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ( \
            SELECT node_id, revision FROM computer_route_bindings WHERE state <> 'retired' \
            UNION \
            SELECT node_id, revision FROM computer_route_cleanup_jobs \
            WHERE state NOT IN ('completed', 'cancelled') \
         )",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(storage_error("count total occupied Tunnel slots"))?;

    let owner: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ( \
            SELECT node_id, revision FROM computer_route_bindings \
            WHERE owner_user_id = ? AND state <> 'retired' \
            UNION \
            SELECT node_id, revision FROM computer_route_cleanup_jobs \
            WHERE owner_user_id = ? AND state NOT IN ('completed', 'cancelled') \
         )",
    )
    .bind(owner_user_id)
    .bind(owner_user_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(storage_error("count owner occupied Tunnel slots"))?;

    Ok(QuotaUsage {
        occupied_total: usize::try_from(total).unwrap_or(0),
        occupied_owner: usize::try_from(owner).unwrap_or(0),
    })
}

async fn reserve_route_binding_tx(
    conn: &mut SqliteConnection,
    input: &ReserveBindingInput<'_>,
) -> TalosResult<ReserveBindingResult> {
    let revoked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM agent_nodes WHERE node_id = ? AND revoked <> 0)",
    )
    .bind(input.node_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(storage_error("check Computer revocation in reservation"))?;
    if revoked {
        return Ok(ReserveBindingResult::NodeRevoked);
    }

    let existing_row = sqlx::query(&format!(
        "SELECT {ROUTE_BINDING_COLUMNS} FROM computer_route_bindings WHERE node_id = ?"
    ))
    .bind(input.node_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error("read existing route binding in reservation"))?;

    let existing = existing_row
        .as_ref()
        .map(row_to_route_binding)
        .transpose()?;

    let max_cleanup_rev: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(revision), 0) FROM computer_route_cleanup_jobs WHERE node_id = ?",
    )
    .bind(input.node_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(storage_error("read max cleanup revision in reservation"))?;
    let min_next_rev = u64::try_from(max_cleanup_rev)
        .unwrap_or(0)
        .saturating_add(1);

    let next_revision = match existing {
        Some(binding) if binding.state != RouteBindingState::Retired => {
            if binding.owner_user_id != input.owner_user_id {
                return Ok(ReserveBindingResult::OwnerMismatch);
            }
            return Ok(ReserveBindingResult::Existing(binding));
        }
        Some(retired) => retired.revision.saturating_add(1).max(min_next_rev),
        None => min_next_rev,
    };

    let usage = count_occupied_slots_on(conn, input.owner_user_id).await?;
    if usage.occupied_total >= input.deployment_effective_max_slots
        || usage.occupied_owner >= input.per_owner_max_slots
    {
        return Ok(ReserveBindingResult::QuotaExceeded(usage));
    }

    let allocation_name = (input.allocation_name_fn)(input.node_id, next_revision);
    let rows = sqlx::query(&format!(
        "INSERT INTO computer_route_bindings \
         (node_id, owner_user_id, revision, allocation_id, allocation_name, state, \
          tunnel_id, hostname, dns_records_json, connector_incarnation, recovery_capable, \
          created_at, updated_at, last_connected_at, disconnected_since, last_activity_at, \
          activity_generation, pending_work_count, active_work_count, update_handoff_until, \
          reopen_requested) \
         VALUES (?, ?, ?, ?, ?, 'provisioning', NULL, NULL, '[]', NULL, 0, ?, ?, NULL, NULL, NULL, 0, 0, 0, NULL, 0) \
         ON CONFLICT(node_id) DO UPDATE SET \
            owner_user_id = excluded.owner_user_id, \
            revision = excluded.revision, \
            allocation_id = excluded.allocation_id, \
            allocation_name = excluded.allocation_name, \
            state = 'provisioning', \
            tunnel_id = NULL, \
            hostname = NULL, \
            dns_records_json = '[]', \
            connector_incarnation = NULL, \
            recovery_capable = 0, \
            created_at = excluded.created_at, \
            updated_at = excluded.updated_at, \
            last_connected_at = NULL, \
            disconnected_since = NULL, \
            last_activity_at = NULL, \
            activity_generation = 0, \
            pending_work_count = 0, \
            active_work_count = 0, \
            update_handoff_until = NULL, \
            reopen_requested = 0 \
         RETURNING {ROUTE_BINDING_COLUMNS}"
    ))
    .bind(input.node_id)
    .bind(input.owner_user_id)
    .bind(next_revision as i64)
    .bind(input.allocation_id)
    .bind(&allocation_name)
    .bind(input.now)
    .bind(input.now)
    .fetch_all(&mut *conn)
    .await
    .map_err(storage_error("persist route binding reservation"))?;

    let reserved = rows
        .into_iter()
        .next()
        .as_ref()
        .ok_or_else(|| TalosError::internal("Failed to return reserved route binding."))
        .and_then(row_to_route_binding)?;
    Ok(ReserveBindingResult::Reserved(reserved))
}
