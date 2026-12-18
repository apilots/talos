//! Pure SQLite persistence for Swarms and Swarm members.

use std::sync::Arc;

use sqlx::migrate::Migrator;

use talos_error::{TalosError, TalosResult};
use talos_storage::{SqliteStorage, Storage, StorageTransaction};
use talos_types::{SwarmBoardPost, SwarmBudget, SwarmPlanPreview, SwarmStatus};

use super::types::{
    activity_state_str, conflict, not_found, parse_board_post_row, parse_member_row,
    parse_swarm_row, require_changed, role_str, swarm_status_str, workspace_mode_str,
    AddMemberParams, CreateSwarmParams, CreateSwarmResult, MemberStateUpdate, ReopenSwarmParams,
    SwarmMemberRecord, SwarmRecord,
};
use talos_storage::{encode_json, opt_encode_json, StorageQueryExt, StorageTxQueryExt};

#[derive(Clone)]
pub struct SwarmStore {
    pub(super) storage: Arc<SqliteStorage>,
    _runtime_lease: Option<Arc<dyn Send + Sync>>,
}

static MIGRATOR: Migrator = sqlx::migrate!("./src/swarm/migrations/sqlite");

impl SwarmStore {
    /// Opens a database in the owning Worker's local namespace, never the Server's database.
    /// The caller is responsible for resolving the namespace under the Worker runtime lease.
    pub async fn open_worker_store(path: &std::path::Path) -> TalosResult<Self> {
        let path = path
            .to_str()
            .ok_or_else(|| TalosError::internal("Invalid Swarm database path."))?;
        let storage = Arc::new(SqliteStorage::new_with_max_connections(path, 4).await?);
        MIGRATOR.run(storage.pool()).await.map_err(|error| {
            TalosError::internal_with_source("Initialize Worker Swarm storage.", error)
        })?;
        Ok(Self::new(storage))
    }

    #[cfg(test)]
    pub(super) async fn isolated_test_store() -> (Arc<SqliteStorage>, Self) {
        let storage = Arc::new(
            SqliteStorage::new_with_max_connections(":memory:", 1)
                .await
                .unwrap(),
        );
        MIGRATOR.run(storage.pool()).await.unwrap();
        (storage.clone(), Self::new(storage))
    }

    fn new(storage: Arc<SqliteStorage>) -> Self {
        Self {
            storage,
            _runtime_lease: None,
        }
    }

    pub fn with_runtime_lease(mut self, lease: Arc<dyn Send + Sync>) -> Self {
        self._runtime_lease = Some(lease);
        self
    }

    pub async fn create_swarm(&self, params: CreateSwarmParams) -> TalosResult<CreateSwarmResult> {
        let budget = opt_encode_json(params.budget.as_ref(), "swarm budget")?.unwrap_or_default();
        let max_conc = params.max_concurrency.max(1).to_string();
        let created_at = params.created_at.to_string();
        let baseline = params.coordinator_token_baseline.to_string();
        self.storage.with_write_tx(async |tx| {
            // The write transaction also serializes against reopen on another
            // connection or process. An existing request is replayed even after
            // a newer Swarm has taken over the coordinator.
            let ins = "INSERT INTO swarms (
                           swarm_id, user_id, coordinator_session_id, client_request_id, title,
                           objective, plan_confirmed, status, max_concurrency, budget_json,
                           created_at, coordinator_token_baseline
                       )
                       SELECT ?, ?, ?, ?, ?, ?, 0, 'pending_confirmation', ?, NULLIF(?, ''), ?, ?
                       WHERE NOT EXISTS (
                           SELECT 1 FROM swarms WHERE coordinator_session_id = ?
                           AND status IN ('pending_confirmation', 'active')
                       )
                       ON CONFLICT(coordinator_session_id, client_request_id) DO NOTHING";
            let changed = tx
                .execute(
                    ins,
                    &[
                        &params.swarm_id,
                        &params.user_id,
                        &params.coordinator_session_id,
                        &params.client_request_id,
                        &params.title,
                        &params.objective,
                        &max_conc,
                        &budget,
                        &created_at,
                        &baseline,
                        &params.coordinator_session_id,
                    ],
                )
                .await?;
            let row = tx
                .query_opt(
                    "SELECT * FROM swarms WHERE coordinator_session_id = ? AND client_request_id = ? AND user_id = ?",
                    &[&params.coordinator_session_id, &params.client_request_id, &params.user_id],
                )
                .await?
                .ok_or_else(|| conflict("Session already has an active or pending swarm."))?;
            Ok(CreateSwarmResult {
                swarm: parse_swarm_row(&row)?,
                created: changed > 0,
            })
        })
        .await
    }

    pub async fn get_swarm(&self, swarm_id: &str) -> TalosResult<Option<SwarmRecord>> {
        self.storage
            .query_opt("SELECT * FROM swarms WHERE swarm_id = ?", &[swarm_id])
            .await?
            .as_ref()
            .map(parse_swarm_row)
            .transpose()
    }

    /// Read a Swarm within the binding of an already-authorized coordinator Session.
    pub async fn get_swarm_for_coordinator(
        &self,
        swarm_id: &str,
        coordinator_session_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<SwarmRecord>> {
        self.storage
            .query_opt(
                "SELECT * FROM swarms WHERE swarm_id = ? AND coordinator_session_id = ? AND user_id = ?",
                &[swarm_id, coordinator_session_id, user_id],
            )
            .await?
            .as_ref()
            .map(parse_swarm_row)
            .transpose()
    }

    pub async fn get_active_or_pending_for_session(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<SwarmRecord>> {
        let sql = "SELECT * FROM swarms WHERE coordinator_session_id = ? AND status IN ('pending_confirmation', 'active') ORDER BY created_at DESC, rowid DESC LIMIT 1";
        self.storage
            .query_opt(sql, &[session_id])
            .await?
            .as_ref()
            .map(parse_swarm_row)
            .transpose()
    }

    pub async fn list_swarms_for_session(
        &self,
        coordinator_session_id: &str,
    ) -> TalosResult<Vec<SwarmRecord>> {
        let sql = "SELECT * FROM swarms WHERE coordinator_session_id = ? ORDER BY created_at DESC, rowid DESC";
        self.storage
            .query(sql, &[coordinator_session_id])
            .await?
            .iter()
            .map(parse_swarm_row)
            .collect()
    }

    pub async fn list_swarms_by_status(
        &self,
        status: SwarmStatus,
    ) -> TalosResult<Vec<SwarmRecord>> {
        let sql = "SELECT * FROM swarms WHERE status = ? ORDER BY created_at ASC, swarm_id ASC";
        self.storage
            .query(sql, &[swarm_status_str(status)])
            .await?
            .iter()
            .map(parse_swarm_row)
            .collect()
    }

    pub async fn set_plan_preview(
        &self,
        swarm_id: &str,
        preview: &SwarmPlanPreview,
        max_concurrency: u32,
        budget: Option<&SwarmBudget>,
    ) -> TalosResult<SwarmRecord> {
        let preview_json = encode_json(preview, "swarm plan preview")?;
        let budget_json = opt_encode_json(budget, "swarm budget")?.unwrap_or_default();
        let max_conc = max_concurrency.max(1).to_string();
        let sql = "UPDATE swarms SET plan_preview_json = ?, max_concurrency = ?, budget_json = NULLIF(?, '') WHERE swarm_id = ? RETURNING *";
        let row = self
            .storage
            .query_opt(sql, &[&preview_json, &max_conc, &budget_json, swarm_id])
            .await?
            .ok_or_else(|| not_found("Swarm not found."))?;
        parse_swarm_row(&row)
    }

    pub async fn confirm_plan(&self, swarm_id: &str) -> TalosResult<SwarmRecord> {
        let swarm_id = swarm_id.to_owned();
        self.storage.with_write_tx(async |tx| {
                tx.execute(
                    "UPDATE swarms SET plan_confirmed = 1, status = 'active' WHERE swarm_id = ? AND status = 'pending_confirmation' AND cancel_reason IS NULL AND plan_preview_json IS NOT NULL",
                    &[&swarm_id],
                )
                .await?;
                let row = tx
                    .query_opt("SELECT * FROM swarms WHERE swarm_id = ?", &[&swarm_id])
                    .await?
                    .ok_or_else(|| not_found("Swarm not found."))?;
                let swarm = parse_swarm_row(&row)?;
                if swarm.status == SwarmStatus::Active && swarm.cancel_reason.is_none() {
                    return Ok(swarm);
                }
                if swarm.status.is_terminal() {
                    return Err(conflict("Cannot confirm a swarm that has already ended."));
                }
                Err(conflict(
                    "Swarm plan preview must be set before confirmation.",
                ))
            })
            .await
    }

    pub async fn list_pending_cancellations(&self) -> TalosResult<Vec<SwarmRecord>> {
        self.storage
            .query("SELECT * FROM swarms WHERE cancel_reason IS NOT NULL", &[])
            .await?
            .iter()
            .map(parse_swarm_row)
            .collect()
    }

    pub async fn request_cancel(&self, swarm_id: &str, reason: &str) -> TalosResult<SwarmRecord> {
        let row = self.storage
            .query_opt(
                "UPDATE swarms SET cancel_reason = COALESCE(cancel_reason, ?), coordinator_wakeup_pending = 0
                 WHERE swarm_id = ? AND status IN ('pending_confirmation', 'active') RETURNING *",
                &[reason, swarm_id],
            )
            .await?
            .ok_or_else(|| conflict("Swarm no longer accepts cancellation."))?;
        parse_swarm_row(&row)
    }

    pub async fn finish_cancel(&self, swarm_id: &str, now: i64) -> TalosResult<SwarmRecord> {
        let now = now.to_string();
        self.storage.with_write_tx(async |tx| {
            tx.execute(
                "INSERT INTO swarm_board_posts (swarm_id, seq, sender, recipients_json, kind, body, created_at)
                 SELECT swarm_id, latest_seq + 1, 'coordinator', ?, 'cancel', cancel_reason, ?
                 FROM swarms WHERE swarm_id = ? AND cancel_reason IS NOT NULL",
                &[r#"["@all"]"#, &now, swarm_id],
            ).await?;
            let row = tx.query_opt(
                "UPDATE swarms SET status = 'cancelled', cancel_reason = NULL, closed_at = ?,
                 latest_seq = latest_seq + 1, last_board_at = ?, coordinator_wakeup_pending = 0
                 WHERE swarm_id = ? AND cancel_reason IS NOT NULL RETURNING *",
                &[&now, &now, swarm_id],
            ).await?.ok_or_else(|| conflict("Swarm has no pending cancellation."))?;
            parse_swarm_row(&row)
        }).await
    }

    pub async fn update_swarm_status(
        &self,
        swarm_id: &str,
        status: SwarmStatus,
        closed_at: Option<i64>,
    ) -> TalosResult<SwarmRecord> {
        let closed_at = closed_at.map(|ts| ts.to_string()).unwrap_or_default();
        let sql = "UPDATE swarms SET status = ?, closed_at = CAST(NULLIF(?, '') AS INTEGER) WHERE swarm_id = ? RETURNING *";
        let row = self
            .storage
            .query_opt(sql, &[swarm_status_str(status), &closed_at, swarm_id])
            .await?
            .ok_or_else(|| not_found("Swarm not found."))?;
        parse_swarm_row(&row)
    }

    pub async fn reopen_swarm(
        &self,
        params: ReopenSwarmParams,
        divider_body: Option<String>,
    ) -> TalosResult<(SwarmRecord, Option<SwarmBoardPost>)> {
        self.storage.with_write_tx(async |tx| {
                let row = tx
                    .query_opt("SELECT * FROM swarms WHERE swarm_id = ?", &[&params.swarm_id])
                    .await?
                    .ok_or_else(|| not_found("Swarm not found."))?;
                let swarm = parse_swarm_row(&row)?;
                if tx
                    .exists(
                        "SELECT 1 FROM swarms WHERE coordinator_session_id = ? AND swarm_id != ? AND status IN ('pending_confirmation', 'active') LIMIT 1",
                        &[&swarm.coordinator_session_id, &params.swarm_id],
                    )
                    .await?
                {
                    return Err(conflict(
                        "Session already has another active or pending swarm.",
                    ));
                }
                if swarm.cancel_reason.is_some() {
                    return Err(conflict("Swarm cancellation has not settled yet."));
                }
                let was_terminal = swarm.status.is_terminal();
                let next_status = if swarm.plan_confirmed {
                    SwarmStatus::Active
                } else {
                    SwarmStatus::PendingConfirmation
                };
                let divider_body =
                    divider_body.filter(|_| next_status == SwarmStatus::Active);
                let next_seq = if divider_body.is_some() {
                    swarm.latest_seq + 1
                } else {
                    swarm.latest_seq
                };
                let next_seq_str = next_seq.to_string();
                let now_str = chrono::Utc::now().timestamp().to_string();
                let has_divider = if divider_body.is_some() { "1" } else { "0" };
                let clear_terminal = if was_terminal { "1" } else { "0" };
                let next_title = params
                    .title
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| swarm.title.clone());
                let next_max_conc = params
                    .max_concurrency
                    .map(|c| c.max(1))
                    .unwrap_or(swarm.max_concurrency)
                    .to_string();
                let budget_json = opt_encode_json(
                    params.budget.as_ref().or(swarm.budget.as_ref()),
                    "swarm budget",
                )?
                .unwrap_or_default();

                let updated_row = tx
                    .query_opt(
                        "UPDATE swarms
                         SET status = ?,
                             objective = ?,
                             title = ?,
                             max_concurrency = CAST(? AS INTEGER),
                             budget_json = NULLIF(?, ''),
                             closed_at = NULL,
                             stall_notified_seq = NULL,
                             latest_seq = CAST(? AS INTEGER),
                             last_board_at = CASE WHEN ? = '1' THEN CAST(? AS INTEGER) ELSE last_board_at END,
                             coordinator_last_read_seq = CASE WHEN ? = '1' THEN MAX(coordinator_last_read_seq, CAST(? AS INTEGER)) ELSE coordinator_last_read_seq END,
                             coordinator_wakeup_pending = CASE WHEN ? = '1' THEN 0 ELSE coordinator_wakeup_pending END
                         WHERE swarm_id = ?
                         RETURNING *",
                        &[
                            swarm_status_str(next_status),
                            &params.objective,
                            &next_title,
                            &next_max_conc,
                            &budget_json,
                            &next_seq_str,
                            has_divider,
                            &now_str,
                            clear_terminal,
                            &next_seq_str,
                            clear_terminal,
                            &params.swarm_id,
                        ],
                    )
                    .await?
                    .ok_or_else(|| not_found("Swarm not found."))?;

                let divider = match divider_body {
                    Some(body) => {
                        let post_row = tx
                            .query_opt(
                                "INSERT INTO swarm_board_posts (swarm_id, seq, sender, recipients_json, kind, body, created_at) VALUES (?, CAST(? AS INTEGER), 'coordinator', '[]', 'update', ?, CAST(? AS INTEGER)) RETURNING *",
                                &[&params.swarm_id, &next_seq_str, &body, &now_str],
                            )
                            .await?
                            .ok_or_else(|| {
                                TalosError::internal("Inserted resume divider post is missing.")
                            })?;
                        Some(parse_board_post_row(&post_row)?)
                    }
                    None => None,
                };

                if was_terminal {
                    tx.execute(
                        "UPDATE swarm_members SET last_read_seq = MAX(last_read_seq, CAST(? AS INTEGER)) WHERE swarm_id = ? AND activity_state != 'removed'",
                        &[&next_seq_str, &params.swarm_id],
                    )
                    .await?;
                }
                Ok((parse_swarm_row(&updated_row)?, divider))
            })
            .await
    }

    pub async fn set_coordinator_wakeup(&self, swarm_id: &str, pending: bool) -> TalosResult<()> {
        let flag = if pending { "1" } else { "0" };
        self.exec_swarm(
            "UPDATE swarms SET coordinator_wakeup_pending = ? WHERE swarm_id = ?",
            &[flag, swarm_id],
        )
        .await
    }

    pub async fn mark_coordinator_read(
        &self,
        swarm_id: &str,
        last_read_seq: u64,
        clear_wakeup: bool,
    ) -> TalosResult<()> {
        let seq = last_read_seq.to_string();
        let clear = if clear_wakeup { "1" } else { "0" };
        let sql = "UPDATE swarms SET coordinator_last_read_seq = MAX(coordinator_last_read_seq, CAST(? AS INTEGER)), coordinator_wakeup_pending = CASE WHEN ? = '1' AND latest_seq <= CAST(? AS INTEGER) THEN 0 ELSE coordinator_wakeup_pending END WHERE swarm_id = ?";
        self.exec_swarm(sql, &[&seq, clear, &seq, swarm_id]).await
    }

    pub async fn mark_stall_notified(&self, swarm_id: &str, seq: u64) -> TalosResult<()> {
        let seq = seq.to_string();
        self.exec_swarm(
            "UPDATE swarms SET stall_notified_seq = CAST(? AS INTEGER) WHERE swarm_id = ?",
            &[&seq, swarm_id],
        )
        .await
    }

    pub async fn add_member(&self, params: AddMemberParams) -> TalosResult<SwarmMemberRecord> {
        let owned = encode_json(&params.owned_paths, "swarm member owned_paths")?;
        let excl = encode_json(&params.exclusions, "swarm member exclusions")?;
        let root = params.worktree_checkout_root.unwrap_or_default();
        let base = params.worktree_base_rev.unwrap_or_default();
        let created = params.created_at.to_string();
        self.storage.with_write_tx(async |tx| {
                let ins = "INSERT INTO swarm_members (swarm_id, member_name, session_id, agent_path, role, workspace_mode, worktree_checkout_root, worktree_base_rev, owned_paths_json, exclusions_json, activity_state, created_at) VALUES (?, ?, ?, ?, ?, ?, NULLIF(?, ''), NULLIF(?, ''), ?, ?, ?, ?) ON CONFLICT DO NOTHING";
                let changed = tx
                    .execute(
                        ins,
                        &[
                            &params.swarm_id,
                            &params.member_name,
                            &params.session_id,
                            params.agent_path.as_str(),
                            role_str(params.role),
                            workspace_mode_str(params.workspace_mode),
                            &root,
                            &base,
                            &owned,
                            &excl,
                            activity_state_str(params.activity_state),
                            &created,
                        ],
                    )
                    .await?;
                if changed == 0 {
                    return Err(conflict(
                        "Swarm member name or session is already registered.",
                    ));
                }
                let row = tx
                    .query_opt(
                        "SELECT * FROM swarm_members WHERE swarm_id = ? AND member_name = ?",
                        &[&params.swarm_id, &params.member_name],
                    )
                    .await?
                    .ok_or_else(|| TalosError::internal("Inserted swarm member is missing."))?;
                parse_member_row(&row)
            })
            .await
    }

    /// Deletes a member row; only used to roll back a partially spawned `add` batch.
    pub async fn delete_member(&self, swarm_id: &str, member_name: &str) -> TalosResult<bool> {
        let sql = "DELETE FROM swarm_members WHERE swarm_id = ? AND member_name = ?";
        Ok(self.storage.execute(sql, &[swarm_id, member_name]).await? > 0)
    }

    pub async fn get_member(
        &self,
        swarm_id: &str,
        member_name: &str,
    ) -> TalosResult<Option<SwarmMemberRecord>> {
        self.storage
            .query_opt(
                "SELECT * FROM swarm_members WHERE swarm_id = ? AND member_name = ?",
                &[swarm_id, member_name],
            )
            .await?
            .as_ref()
            .map(parse_member_row)
            .transpose()
    }

    pub async fn get_member_by_session(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<SwarmMemberRecord>> {
        self.storage
            .query_opt(
                "SELECT * FROM swarm_members WHERE session_id = ?",
                &[session_id],
            )
            .await?
            .as_ref()
            .map(parse_member_row)
            .transpose()
    }

    pub async fn list_members(&self, swarm_id: &str) -> TalosResult<Vec<SwarmMemberRecord>> {
        let sql = "SELECT * FROM swarm_members WHERE swarm_id = ? ORDER BY created_at ASC, member_name ASC";
        self.storage
            .query(sql, &[swarm_id])
            .await?
            .iter()
            .map(parse_member_row)
            .collect()
    }

    pub async fn update_member_state(
        &self,
        update: MemberStateUpdate,
    ) -> TalosResult<SwarmMemberRecord> {
        let reason = update.pause_reason.unwrap_or_default();
        let turn_id = update.pending_turn_id.unwrap_or_default();
        let action_id = update.pending_action_id.unwrap_or_default();
        let removed = update
            .removed_at
            .map(|ts| ts.to_string())
            .unwrap_or_default();
        // A late Turn settlement must not resurrect a retired member. Keep the write
        // and the fallback read in the same writer transaction.
        self.storage
            .with_write_tx(async |tx| {
                let row = tx.query_opt(
                    "UPDATE swarm_members SET activity_state = ?, pause_reason = NULLIF(?, ''), pending_turn_id = NULLIF(?, ''), pending_action_id = NULLIF(?, ''), removed_at = CAST(NULLIF(?, '') AS INTEGER) WHERE swarm_id = ? AND member_name = ? AND activity_state != 'removed' RETURNING *",
                    &[
                        activity_state_str(update.activity_state),
                        &reason,
                        &turn_id,
                        &action_id,
                        &removed,
                        &update.swarm_id,
                        &update.member_name,
                    ],
                ).await?;
                let row = match row {
                    Some(row) => row,
                    None => tx.query_opt(
                        "SELECT * FROM swarm_members WHERE swarm_id = ? AND member_name = ?",
                        &[&update.swarm_id, &update.member_name],
                    ).await?.ok_or_else(|| not_found("Swarm member not found."))?,
                };
                parse_member_row(&row)
            })
            .await
    }

    pub async fn set_member_landed_rev(
        &self,
        swarm_id: &str,
        member_name: &str,
        landed_rev: &str,
    ) -> TalosResult<()> {
        let changed = self
            .storage
            .execute(
                "UPDATE swarm_members SET landed_rev = ? WHERE swarm_id = ? AND member_name = ?",
                &[landed_rev, swarm_id, member_name],
            )
            .await?;
        require_changed(changed, "Swarm member not found.")
    }

    pub async fn mark_member_read(
        &self,
        swarm_id: &str,
        member_name: &str,
        last_read_seq: u64,
    ) -> TalosResult<()> {
        let seq = last_read_seq.to_string();
        let changed = self
            .storage
            .execute(
                "UPDATE swarm_members SET last_read_seq = MAX(last_read_seq, CAST(? AS INTEGER)) WHERE swarm_id = ? AND member_name = ?",
                &[&seq, swarm_id, member_name],
            )
            .await?;
        require_changed(changed, "Swarm member not found.")
    }

    async fn exec_swarm(&self, sql: &str, params: &[&str]) -> TalosResult<()> {
        require_changed(self.storage.execute(sql, params).await?, "Swarm not found.")
    }
}
