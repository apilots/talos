//! Owner-scoped Agent Team grouping, Leader handoff, Team move, and deletion guards.
use super::*;
use crate::sqlite_helpers::StorageTxQueryExt;
mod leadership;
pub(super) use leadership::Successor;
use talos_types::AgentRole;

pub const DEFAULT_TEAM_NAME: &str = "Talos";
const ERR_TEAM: &str = "Stored Agent Team record is invalid.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTeamRecord {
    pub team_id: String,
    pub name: String,
    pub is_default: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentMembership {
    pub team_id: Option<String>,
    pub role: Option<AgentRole>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedAgentState {
    pub presentation: AgentPresentation,
    pub team_id: Option<String>,
    pub role: Option<AgentRole>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamHandoffOutcome {
    pub team_id: String,
    pub previous_leader_id: String,
    pub previous_leader: SavedAgentState,
    pub new_leader_id: String,
    pub new_leader: SavedAgentState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamMoveOutcome {
    pub agent_id: String,
    pub agent: SavedAgentState,
    pub new_source_leader_id: Option<String>,
    pub new_source_leader: Option<SavedAgentState>,
}

pub(super) fn decode_role(raw: Option<String>) -> TalosResult<Option<AgentRole>> {
    match raw.as_deref() {
        None | Some("") => Ok(None),
        Some("leader") => Ok(Some(AgentRole::Leader)),
        Some("member") => Ok(Some(AgentRole::Member)),
        Some(_) => Err(TalosError::internal("Stored Agent role is invalid.")),
    }
}

fn decode_team_row(row: &talos_storage::Row) -> TalosResult<AgentTeamRecord> {
    Ok(AgentTeamRecord {
        team_id: row.req_str("team_id", ERR_TEAM)?,
        name: row.req_str("name", ERR_TEAM)?,
        is_default: row.req_i64("is_default", ERR_TEAM)? != 0,
        created_at: row.req_i64("created_at", ERR_TEAM)?,
        updated_at: row.req_i64("updated_at", ERR_TEAM)?,
    })
}

pub(super) async fn has_unresolved_operations(
    tx: &mut dyn StorageTransaction,
    agent_id: &str,
) -> TalosResult<bool> {
    tx.exists(UNRESOLVED_OPERATIONS, &[agent_id]).await
}

async fn finish_team_write<T>(
    tx: Box<dyn StorageTransaction>,
    result: TalosResult<T>,
) -> TalosResult<T> {
    if result.is_ok() {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    result
}

const MEMBERSHIP: &str = "SELECT team_id, role FROM agents
    WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0 AND user_id = ?";

fn membership(row: &talos_storage::Row) -> TalosResult<AgentMembership> {
    Ok(AgentMembership {
        team_id: row.opt_non_empty("team_id"),
        role: decode_role(row.opt_non_empty("role"))?,
    })
}

async fn team_has_leader(
    tx: &mut dyn StorageTransaction,
    user_id: &str,
    team_id: &str,
) -> TalosResult<bool> {
    tx.exists(
        "SELECT 1 FROM agents WHERE pending = 0 AND retired = 0 AND system = 0
           AND user_id = ? AND team_id = ? AND role = 'leader' LIMIT 1",
        &[user_id, team_id],
    )
    .await
}

async fn has_other_team_members(
    tx: &mut dyn StorageTransaction,
    user_id: &str,
    team_id: &str,
    agent_id: &str,
) -> TalosResult<bool> {
    tx.exists(
        "SELECT 1 FROM agents WHERE pending = 0 AND retired = 0 AND system = 0
           AND user_id = ? AND team_id = ? AND agent_id <> ? LIMIT 1",
        &[user_id, team_id, agent_id],
    )
    .await
}

async fn require_owned_team(
    transaction: &mut dyn StorageTransaction,
    user_id: &str,
    team_id: &str,
) -> TalosResult<AgentTeamRecord> {
    let rows = transaction
        .query(
            "SELECT team_id, name, is_default, created_at, updated_at
             FROM agent_teams
             WHERE user_id = ? AND team_id = ?",
            &[user_id, team_id],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Team was not found."))?;
    decode_team_row(row)
}

async fn read_saved_state_in(
    transaction: &mut dyn StorageTransaction,
    agent_id: &str,
    user_id: &str,
) -> TalosResult<Option<SavedAgentState>> {
    let rows = transaction
        .query(
            "SELECT shape, color, file_id, model_selection, revision, created_at, updated_at, team_id, role
             FROM agents
             WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0
               AND user_id = ? AND revision > 0",
            &[agent_id, user_id],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    Ok(Some(SavedAgentState {
        presentation: decode_presentation_row(row)?,
        team_id: row.opt_non_empty("team_id"),
        role: decode_role(row.opt_non_empty("role"))?,
    }))
}

pub(super) async fn ensure_default_team_in(
    transaction: &mut dyn StorageTransaction,
    user_id: &str,
    now: &str,
) -> TalosResult<AgentTeamRecord> {
    if user_id.trim().is_empty() {
        return Err(TalosError::authorization_denied());
    }
    const DEFAULT_TEAM: &str = "SELECT team_id, name, is_default, created_at, updated_at
        FROM agent_teams WHERE user_id = ? AND is_default = 1";
    let existing = transaction.query(DEFAULT_TEAM, &[user_id]).await?;
    let default_team = if let Some(row) = existing.first() {
        decode_team_row(row)?
    } else {
        let team_id = uuid::Uuid::new_v4().to_string();
        transaction
            .execute(
                "INSERT INTO agent_teams(team_id, user_id, name, name_key, is_default, created_at, updated_at)
                 VALUES (?, ?, ?, lower(?), 1, ?, ?)
                 ON CONFLICT(user_id) WHERE is_default = 1 DO NOTHING",
                &[&team_id, user_id, DEFAULT_TEAM_NAME, DEFAULT_TEAM_NAME, now, now],
            )
            .await?;
        let rows = transaction.query(DEFAULT_TEAM, &[user_id]).await?;
        let row = rows
            .first()
            .ok_or_else(|| TalosError::internal("Missing default Talos Team."))?;
        decode_team_row(row)?
    };

    // Import owned ungrouped Agents once, selecting earliest created_at then agent_id as Leader.
    let ungrouped = transaction
        .query(
            "SELECT a.agent_id
             FROM agents a
             LEFT JOIN sessions s
               ON a.conversation_session_id IS NOT NULL
              AND s.session_key = a.conversation_session_id
              AND s.retired = 0
             WHERE a.pending = 0
               AND a.retired = 0
               AND a.system = 0
               AND a.team_id IS NULL
               AND (
                   a.user_id = ?
                   OR (
                       a.user_id = ''
                       AND s.session_key IS NOT NULL
                       AND COALESCE(
                           NULLIF(json_extract(s.binding_json, '$.workspace.user_id'), ''),
                           NULLIF(s.workspace_user_id, ''),
                           s.user_id
                       ) = ?
                   )
               )
             ORDER BY a.created_at ASC, a.agent_id ASC",
            &[user_id, user_id],
        )
        .await?;
    if !ungrouped.is_empty() {
        let mut has_leader = team_has_leader(transaction, user_id, &default_team.team_id).await?;
        for row in ungrouped {
            let agent_id = row.req_str("agent_id", ERR_TEAM)?;
            let role = if !has_leader {
                has_leader = true;
                "leader"
            } else {
                "member"
            };
            transaction
                .execute(
                    "UPDATE agents
                     SET user_id = ?, team_id = ?, role = ?
                     WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0 AND team_id IS NULL",
                    &[user_id, &default_team.team_id, role, &agent_id],
                )
                .await?;
        }
    }

    Ok(default_team)
}

pub(super) async fn assign_team_on_save_in(
    transaction: &mut dyn StorageTransaction,
    agent_id: &str,
    user_id: &str,
    system: bool,
    requested_team_id: Option<&str>,
    now: &str,
) -> TalosResult<AgentMembership> {
    if system {
        return Ok(AgentMembership::default());
    }
    let rows = transaction.query(MEMBERSHIP, &[agent_id, user_id]).await?;
    let existing = membership(
        rows.first()
            .ok_or_else(|| TalosError::internal("Missing saved Agent row."))?,
    )?;
    if let (Some(team_id), Some(_)) = (&existing.team_id, existing.role) {
        if requested_team_id.is_some_and(|id| id != team_id) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent already belongs to a different Team.",
            ));
        }
        return Ok(existing);
    }

    let target_team_id = match requested_team_id {
        Some(tid) => require_owned_team(transaction, user_id, tid).await?.team_id,
        None => {
            ensure_default_team_in(transaction, user_id, now)
                .await?
                .team_id
        }
    };
    let other_leader = transaction
        .exists(
            "SELECT 1 AS has_leader
             FROM agents
             WHERE pending = 0 AND retired = 0 AND system = 0
               AND user_id = ? AND team_id = ? AND role = 'leader'
               AND agent_id <> ?
             LIMIT 1",
            &[user_id, &target_team_id, agent_id],
        )
        .await?;
    let (role_str, role) = if other_leader {
        ("member", AgentRole::Member)
    } else {
        ("leader", AgentRole::Leader)
    };
    transaction
        .execute(
            "UPDATE agents
             SET team_id = ?, role = ?
             WHERE agent_id = ? AND pending = 0 AND retired = 0 AND system = 0 AND user_id = ?",
            &[&target_team_id, role_str, agent_id, user_id],
        )
        .await?;
    if !team_has_leader(transaction, user_id, &target_team_id).await? {
        return Err(TalosError::internal("Non-empty Team must have a Leader."));
    }
    Ok(AgentMembership {
        team_id: Some(target_team_id),
        role: Some(role),
    })
}

impl SqliteAgentStore {
    pub(super) async fn ensure_default_team_rows(
        &self,
        user_id: &str,
    ) -> TalosResult<AgentTeamRecord> {
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let result = ensure_default_team_in(transaction.as_mut(), user_id, &now).await;
        finish_team_write(transaction, result).await
    }

    pub(super) async fn list_teams_rows(&self, user_id: &str) -> TalosResult<Vec<AgentTeamRecord>> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let result = async {
            ensure_default_team_in(transaction.as_mut(), user_id, &now).await?;
            let rows = transaction
                .query(
                    "SELECT team_id, name, is_default, created_at, updated_at
                     FROM agent_teams
                     WHERE user_id = ?
                     ORDER BY is_default DESC, created_at ASC, team_id ASC",
                    &[user_id],
                )
                .await?;
            rows.iter()
                .map(decode_team_row)
                .collect::<TalosResult<Vec<_>>>()
        }
        .await;
        finish_team_write(transaction, result).await
    }

    pub(super) async fn create_team_row(
        &self,
        user_id: &str,
        team_id: &str,
        name: &str,
    ) -> TalosResult<AgentTeamRecord> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let trimmed_name = name.trim();
        let trimmed_id = team_id.trim();
        if trimmed_name.is_empty() || trimmed_id.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Team name and identifier cannot be empty.",
            ));
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let result = async {
            ensure_default_team_in(transaction.as_mut(), user_id, &now).await?;
            let existing_by_id = transaction
                .query(
                    "SELECT team_id, user_id, name, name_key, is_default, created_at, updated_at
                     FROM agent_teams
                     WHERE team_id = ?",
                    &[trimmed_id],
                )
                .await?;
            if let Some(row) = existing_by_id.first() {
                let owner = row.req_str("user_id", ERR_TEAM)?;
                let existing_key = row.req_str("name_key", ERR_TEAM)?;
                if owner == user_id && existing_key == trimmed_name.to_lowercase() {
                    return decode_team_row(row);
                }
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "A Team with this identifier already exists.",
                ));
            }
            let existing_by_name = transaction
                .exists(
                    "SELECT team_id FROM agent_teams WHERE user_id = ? AND name_key = lower(?)",
                    &[user_id, trimmed_name],
                )
                .await?;
            if existing_by_name {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "A Team with this name already exists on this Computer.",
                ));
            }
            transaction
                .execute(
                    "INSERT INTO agent_teams(team_id, user_id, name, name_key, is_default, created_at, updated_at)
                     VALUES (?, ?, ?, lower(?), 0, ?, ?)",
                    &[trimmed_id, user_id, trimmed_name, trimmed_name, &now, &now],
                )
                .await?;
            require_owned_team(transaction.as_mut(), user_id, trimmed_id).await
        }
        .await;
        finish_team_write(transaction, result).await
    }

    pub(super) async fn read_agent_membership_row(
        &self,
        agent_id: &str,
        user_id: &str,
    ) -> TalosResult<AgentMembership> {
        if agent_id.is_empty() || user_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        match self
            .storage
            .query_opt(MEMBERSHIP, &[agent_id, user_id])
            .await?
        {
            Some(row) => membership(&row),
            None => Ok(AgentMembership::default()),
        }
    }

    pub(super) async fn check_deletable_row(
        &self,
        agent_id: &str,
        user_id: &str,
    ) -> TalosResult<()> {
        if agent_id.is_empty() || user_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let mut transaction = self.storage.begin_transaction().await?;
        let result = async {
            let rows = transaction.query(MEMBERSHIP, &[agent_id, user_id]).await?;
            let Some(row) = rows.first() else {
                return Ok(());
            };
            if has_unresolved_operations(transaction.as_mut(), agent_id).await? {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Resolve pending Agent deliveries before deleting this Agent.",
                ));
            }
            let member = membership(row)?;
            if let (Some(team), Some(AgentRole::Leader)) = (member.team_id, member.role) {
                if has_other_team_members(transaction.as_mut(), user_id, &team, agent_id).await? {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Hand off Team leadership to another member before deleting the Leader.",
                    ));
                }
            }
            Ok(())
        }
        .await;
        transaction.rollback().await?;
        result
    }
}
