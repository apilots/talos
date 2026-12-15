//! Pure SQLite persistence for Swarms and Swarm members.

use std::sync::Arc;

use talos_error::{TalosError, TalosResult};
use talos_storage::Storage;
use talos_types::{SwarmBudget, SwarmPlanPreview, SwarmStatus};

use super::types::{
    activity_state_str, conflict, encode_opt_json, not_found, parse_member_row, parse_swarm_row,
    require_changed, role_str, swarm_status_str, workspace_mode_str, AddMemberParams,
    CreateSwarmParams, CreateSwarmResult, MemberStateUpdate, ReopenSwarmParams, SwarmMemberRecord,
    SwarmRecord,
};
use crate::sqlite_helpers::encode_json;

pub type DatabaseSwarmStore = SwarmStore;

#[derive(Clone)]
pub struct SwarmStore {
    pub(super) storage: Arc<dyn Storage>,
}

impl SwarmStore {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self { storage }
    }

    pub async fn create_swarm(&self, params: CreateSwarmParams) -> TalosResult<CreateSwarmResult> {
        let budget = encode_opt_json(params.budget.as_ref(), "swarm budget")?;
        let max_conc = params.max_concurrency.max(1).to_string();
        let created_at = params.created_at.to_string();
        let mut tx = self.storage.begin_transaction().await?;
        let ins = "INSERT INTO swarms (swarm_id, user_id, coordinator_session_id, client_request_id, title, objective, plan_confirmed, status, max_concurrency, budget_json, created_at) VALUES (?, ?, ?, ?, ?, ?, 0, 'pending_confirmation', ?, NULLIF(?, ''), ?) ON CONFLICT(coordinator_session_id, client_request_id) DO NOTHING";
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
                ],
            )
            .await?;
        let sel = "SELECT * FROM swarms WHERE coordinator_session_id = ? AND client_request_id = ?";
        let rows = tx
            .query(
                sel,
                &[&params.coordinator_session_id, &params.client_request_id],
            )
            .await?;
        let swarm = rows
            .first()
            .map(parse_swarm_row)
            .transpose()?
            .ok_or_else(|| TalosError::internal("Created swarm record is missing."))?;
        tx.commit().await?;
        Ok(CreateSwarmResult {
            swarm,
            created: changed > 0,
        })
    }

    pub async fn get_swarm(&self, swarm_id: &str) -> TalosResult<Option<SwarmRecord>> {
        self.query_one_swarm("SELECT * FROM swarms WHERE swarm_id = ?", &[swarm_id])
            .await
    }

    pub async fn get_active_or_pending_for_session(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<SwarmRecord>> {
        let sql = "SELECT * FROM swarms WHERE coordinator_session_id = ? AND status IN ('pending_confirmation', 'active') ORDER BY created_at DESC, rowid DESC LIMIT 1";
        self.query_one_swarm(sql, &[session_id]).await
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
        let budget_json = encode_opt_json(budget, "swarm budget")?;
        let max_conc = max_concurrency.max(1).to_string();
        let sql = "UPDATE swarms SET plan_preview_json = ?, max_concurrency = ?, budget_json = NULLIF(?, '') WHERE swarm_id = ? RETURNING *";
        self.query_one_swarm(sql, &[&preview_json, &max_conc, &budget_json, swarm_id])
            .await?
            .ok_or_else(|| not_found("Swarm not found."))
    }

    pub async fn confirm_plan(&self, swarm_id: &str) -> TalosResult<SwarmRecord> {
        let mut tx = self.storage.begin_transaction().await?;
        tx.execute("UPDATE swarms SET plan_confirmed = 1, status = 'active' WHERE swarm_id = ? AND status = 'pending_confirmation' AND plan_preview_json IS NOT NULL", &[swarm_id]).await?;
        let swarm = tx
            .query("SELECT * FROM swarms WHERE swarm_id = ?", &[swarm_id])
            .await?
            .first()
            .map(parse_swarm_row)
            .transpose()?
            .ok_or_else(|| not_found("Swarm not found."))?;
        if swarm.status == SwarmStatus::Active && swarm.plan_confirmed {
            tx.commit().await?;
            return Ok(swarm);
        }
        tx.rollback().await?;
        if swarm.status.is_terminal() {
            return Err(conflict("Cannot confirm a swarm that has already ended."));
        }
        Err(conflict(
            "Swarm plan preview must be set before confirmation.",
        ))
    }

    pub async fn update_swarm_status(
        &self,
        swarm_id: &str,
        status: SwarmStatus,
        closed_at: Option<i64>,
    ) -> TalosResult<SwarmRecord> {
        let closed_at = closed_at.map(|ts| ts.to_string()).unwrap_or_default();
        let sql = "UPDATE swarms SET status = ?, closed_at = CAST(NULLIF(?, '') AS INTEGER) WHERE swarm_id = ? RETURNING *";
        self.query_one_swarm(sql, &[swarm_status_str(status), &closed_at, swarm_id])
            .await?
            .ok_or_else(|| not_found("Swarm not found."))
    }

    pub async fn reopen_swarm(&self, params: ReopenSwarmParams) -> TalosResult<SwarmRecord> {
        let mut tx = self.storage.begin_transaction().await?;
        let rows = tx
            .query(
                "SELECT * FROM swarms WHERE swarm_id = ?",
                &[&params.swarm_id],
            )
            .await?;
        let Some(swarm) = rows.first().map(parse_swarm_row).transpose()? else {
            tx.rollback().await?;
            return Err(not_found("Swarm not found."));
        };
        let other_rows = tx
            .query(
                "SELECT 1 FROM swarms WHERE coordinator_session_id = ? AND swarm_id != ? AND status IN ('pending_confirmation', 'active') LIMIT 1",
                &[&swarm.coordinator_session_id, &params.swarm_id],
            )
            .await?;
        if !other_rows.is_empty() {
            tx.rollback().await?;
            return Err(conflict(
                "Session already has another active or pending swarm.",
            ));
        }
        let was_terminal = swarm.status.is_terminal();
        let next_status = match swarm.status {
            SwarmStatus::Active => SwarmStatus::Active,
            SwarmStatus::PendingConfirmation => SwarmStatus::PendingConfirmation,
            SwarmStatus::Completed | SwarmStatus::Failed | SwarmStatus::Cancelled => {
                if swarm.plan_confirmed {
                    SwarmStatus::Active
                } else {
                    SwarmStatus::PendingConfirmation
                }
            }
        };
        if was_terminal {
            let latest = swarm.latest_seq.to_string();
            tx.execute(
                "UPDATE swarm_members SET last_read_seq = MAX(last_read_seq, CAST(? AS INTEGER)) WHERE swarm_id = ? AND activity_state != 'removed'",
                &[&latest, &params.swarm_id],
            )
            .await?;
        }
        let next_title = params
            .title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| swarm.title.clone());
        let next_max_conc = params
            .max_concurrency
            .map(|c| c.max(1))
            .unwrap_or(swarm.max_concurrency)
            .to_string();
        let budget_json = encode_opt_json(
            params.budget.as_ref().or(swarm.budget.as_ref()),
            "swarm budget",
        )?;
        let clear_terminal_state = if was_terminal { "1" } else { "0" };
        let updated_rows = tx
            .query(
                "UPDATE swarms
                 SET status = ?,
                     objective = ?,
                     title = ?,
                     max_concurrency = CAST(? AS INTEGER),
                     budget_json = NULLIF(?, ''),
                     closed_at = NULL,
                     stall_notified_seq = NULL,
                     coordinator_last_read_seq = CASE WHEN ? = '1' THEN MAX(coordinator_last_read_seq, latest_seq) ELSE coordinator_last_read_seq END,
                     coordinator_wakeup_pending = CASE WHEN ? = '1' THEN 0 ELSE coordinator_wakeup_pending END
                 WHERE swarm_id = ?
                 RETURNING *",
                &[
                    swarm_status_str(next_status),
                    &params.objective,
                    &next_title,
                    &next_max_conc,
                    &budget_json,
                    clear_terminal_state,
                    clear_terminal_state,
                    &params.swarm_id,
                ],
            )
            .await?;
        let updated = updated_rows
            .first()
            .map(parse_swarm_row)
            .transpose()?
            .ok_or_else(|| not_found("Swarm not found."))?;
        tx.commit().await?;
        Ok(updated)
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
        let sql = "UPDATE swarms SET coordinator_last_read_seq = MAX(coordinator_last_read_seq, CAST(? AS INTEGER)), coordinator_wakeup_pending = CASE WHEN ? = '1' THEN 0 ELSE coordinator_wakeup_pending END WHERE swarm_id = ?";
        self.exec_swarm(sql, &[&seq, clear, swarm_id]).await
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
        let mut tx = self.storage.begin_transaction().await?;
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
            tx.rollback().await?;
            return Err(conflict(
                "Swarm member name or session is already registered.",
            ));
        }
        let rows = tx
            .query(
                "SELECT * FROM swarm_members WHERE swarm_id = ? AND member_name = ?",
                &[&params.swarm_id, &params.member_name],
            )
            .await?;
        let member = rows
            .first()
            .map(parse_member_row)
            .transpose()?
            .ok_or_else(|| TalosError::internal("Inserted swarm member is missing."))?;
        tx.commit().await?;
        Ok(member)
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
        self.query_one_member(
            "SELECT * FROM swarm_members WHERE swarm_id = ? AND member_name = ?",
            &[swarm_id, member_name],
        )
        .await
    }

    pub async fn get_member_by_session(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<SwarmMemberRecord>> {
        self.query_one_member(
            "SELECT * FROM swarm_members WHERE session_id = ?",
            &[session_id],
        )
        .await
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
        let sql = "UPDATE swarm_members SET activity_state = ?, pause_reason = NULLIF(?, ''), pending_turn_id = NULLIF(?, ''), pending_action_id = NULLIF(?, ''), removed_at = CAST(NULLIF(?, '') AS INTEGER) WHERE swarm_id = ? AND member_name = ? RETURNING *";
        self.query_one_member(
            sql,
            &[
                activity_state_str(update.activity_state),
                &reason,
                &turn_id,
                &action_id,
                &removed,
                &update.swarm_id,
                &update.member_name,
            ],
        )
        .await?
        .ok_or_else(|| not_found("Swarm member not found."))
    }

    pub async fn update_member_worktree(
        &self,
        swarm_id: &str,
        member_name: &str,
        checkout_root: Option<&str>,
        base_rev: Option<&str>,
        landed_rev: Option<&str>,
    ) -> TalosResult<SwarmMemberRecord> {
        let sql = "UPDATE swarm_members SET worktree_checkout_root = COALESCE(NULLIF(?, ''), worktree_checkout_root), worktree_base_rev = COALESCE(NULLIF(?, ''), worktree_base_rev), landed_rev = COALESCE(NULLIF(?, ''), landed_rev) WHERE swarm_id = ? AND member_name = ? RETURNING *";
        self.query_one_member(
            sql,
            &[
                checkout_root.unwrap_or_default(),
                base_rev.unwrap_or_default(),
                landed_rev.unwrap_or_default(),
                swarm_id,
                member_name,
            ],
        )
        .await?
        .ok_or_else(|| not_found("Swarm member not found."))
    }

    pub async fn mark_member_read(
        &self,
        swarm_id: &str,
        member_name: &str,
        last_read_seq: u64,
    ) -> TalosResult<()> {
        let seq = last_read_seq.to_string();
        let changed = self.storage.execute("UPDATE swarm_members SET last_read_seq = MAX(last_read_seq, CAST(? AS INTEGER)) WHERE swarm_id = ? AND member_name = ?", &[&seq, swarm_id, member_name]).await?;
        require_changed(changed, "Swarm member not found.")
    }

    pub async fn advance_standing_members_read_seq(
        &self,
        swarm_id: &str,
        min_seq: u64,
    ) -> TalosResult<()> {
        let seq = min_seq.to_string();
        self.storage
            .execute(
                "UPDATE swarm_members SET last_read_seq = MAX(last_read_seq, CAST(? AS INTEGER)) WHERE swarm_id = ? AND activity_state != 'removed'",
                &[&seq, swarm_id],
            )
            .await?;
        Ok(())
    }

    async fn query_one_swarm(
        &self,
        sql: &str,
        params: &[&str],
    ) -> TalosResult<Option<SwarmRecord>> {
        self.storage
            .query(sql, params)
            .await?
            .first()
            .map(parse_swarm_row)
            .transpose()
    }

    async fn query_one_member(
        &self,
        sql: &str,
        params: &[&str],
    ) -> TalosResult<Option<SwarmMemberRecord>> {
        self.storage
            .query(sql, params)
            .await?
            .first()
            .map(parse_member_row)
            .transpose()
    }

    async fn exec_swarm(&self, sql: &str, params: &[&str]) -> TalosResult<()> {
        require_changed(self.storage.execute(sql, params).await?, "Swarm not found.")
    }
}
