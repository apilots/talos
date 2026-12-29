//! Agent definitions, presentation and Team membership.
use agent_protocol::AgentPresentation;
use async_trait::async_trait;
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::{Storage, StorageTransaction};
use talos_types::AgentDefinitionInfo;
use talos_types::AgentRef;

mod merge;
pub use merge::{MergeCommit, MergePlan};
mod catalog;
pub use catalog::{AgentCatalogParams, AgentCatalogRecord};
pub mod teams;
pub use teams::{
    AgentMembership, AgentTeamRecord, SavedAgentState, Successor, TeamHandoffOutcome,
    TeamMoveOutcome, DEFAULT_TEAM_NAME,
};

use crate::sqlite_helpers::{StorageQueryExt, StorageRowExt};

const ERR_METADATA: &str = "Stored Agent metadata is invalid.";

// Catalog checks and the final deletion check under the admission gate must
// agree, even after a terminal journal write releases the active Turn.
pub(crate) const UNRESOLVED_OPERATIONS: &str =
    "SELECT 1 FROM agent_operations WHERE state IN ('pending','admitted','detached')
     AND (sender=?1 OR recipient=?1)";
pub(crate) const OUTSTANDING_EVENTS: &str = "EXISTS(SELECT 1 FROM execution_events e
     WHERE e.session_id=s.session_key AND e.generation=s.generation
       AND (e.event_offset>s.delivered_offset OR e.automation_pending OR e.usage_pending
            OR (e.settlement_json IS NOT NULL AND e.settled=0)))";

#[async_trait]
pub trait AgentStore: Send + Sync {
    async fn inherited_sessions(&self, user: &str, owner: &str) -> TalosResult<Vec<String>>;
    async fn merge_receipt(
        &self,
        user: &str,
        source: &str,
    ) -> TalosResult<Option<talos_types::AgentMergeResponse>>;
    async fn plan_merge(
        &self,
        user: &str,
        request: &talos_types::AgentMergeRequest,
        target_session: &str,
    ) -> TalosResult<MergePlan>;
    async fn commit_merge(
        &self,
        user: &str,
        request: &talos_types::AgentMergeRequest,
        commit: MergeCommit,
    ) -> TalosResult<()>;

    async fn save_agent_with_team(
        &self,
        target: &AgentRef,
        user_id: &str,
        definition: &AgentDefinitionInfo,
        change: &AgentPresentation,
        team_id: Option<&str>,
    ) -> TalosResult<SavedAgentState>;

    async fn list_teams(&self, user_id: &str) -> TalosResult<Vec<AgentTeamRecord>>;

    async fn create_team(
        &self,
        user_id: &str,
        team_id: &str,
        name: &str,
    ) -> TalosResult<AgentTeamRecord>;

    async fn read_agent_membership(
        &self,
        agent_id: &str,
        user_id: &str,
    ) -> TalosResult<AgentMembership>;

    async fn handoff_leader(
        &self,
        user_id: &str,
        leader_id: &str,
        revision: u64,
        successor: Successor<'_>,
    ) -> TalosResult<TeamHandoffOutcome>;

    async fn move_agent_team(
        &self,
        user_id: &str,
        agent_id: &str,
        expected_metadata_revision: u64,
        target_team_id: &str,
        successor_agent_id: Option<&str>,
        expected_successor_revision: Option<u64>,
    ) -> TalosResult<TeamMoveOutcome>;

    async fn read_agent_presentation(
        &self,
        agent_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<AgentPresentation>>;

    async fn retire_definition(
        &self,
        definition: &AgentDefinitionInfo,
        user_id: &str,
    ) -> TalosResult<()>;

    async fn query_catalog(
        &self,
        params: AgentCatalogParams,
    ) -> TalosResult<Vec<(String, agent_protocol::CatalogBinding)>>;

    async fn list_agent_catalog_with_activity(
        &self,
        params: AgentCatalogParams,
        user_id: &str,
    ) -> TalosResult<Vec<AgentCatalogRecord>>;
}

pub struct SqliteAgentStore {
    storage: Arc<dyn Storage>,
}

impl SqliteAgentStore {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self { storage }
    }
}

async fn finish_write<T>(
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

#[async_trait]
impl AgentStore for SqliteAgentStore {
    async fn inherited_sessions(&self, user: &str, owner: &str) -> TalosResult<Vec<String>> {
        self.storage.query("SELECT s.session_key FROM inherited_agent_sessions h
            JOIN sessions s ON s.session_key=h.session_id AND s.user_id=h.user_id
            WHERE h.user_id=? AND h.owner=? AND s.kind='primary' AND s.read_only=1 AND s.settings IS NOT NULL
            AND (s.project_id IS NULL OR EXISTS(SELECT 1 FROM projects p WHERE p.project_id=s.project_id AND p.user_id=h.user_id))
            ORDER BY s.created_at DESC, s.session_key", &[user,owner]).await?.iter()
            .map(|row|row.req_str("session_key",ERR_METADATA)).collect()
    }
    async fn merge_receipt(
        &self,
        user: &str,
        source: &str,
    ) -> TalosResult<Option<talos_types::AgentMergeResponse>> {
        self.read_merge_receipt(user, source).await
    }
    async fn plan_merge(
        &self,
        user: &str,
        request: &talos_types::AgentMergeRequest,
        target_session: &str,
    ) -> TalosResult<MergePlan> {
        let mut tx = self.storage.begin_transaction().await?;
        let result = merge::plan(tx.as_mut(), user, request, target_session).await;
        tx.rollback().await?;
        result
    }
    async fn commit_merge(
        &self,
        user: &str,
        request: &talos_types::AgentMergeRequest,
        commit: MergeCommit,
    ) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        let result = merge::commit(tx.as_mut(), user, request, commit).await;
        finish_write(tx, result).await
    }

    async fn save_agent_with_team(
        &self,
        target: &AgentRef,
        user_id: &str,
        definition: &AgentDefinitionInfo,
        change: &AgentPresentation,
        team_id: Option<&str>,
    ) -> TalosResult<SavedAgentState> {
        if definition.agent_id != target.agent_id {
            return Err(TalosError::internal(
                "Execution runtime returned an unexpected Agent identity.",
            ));
        }
        if target.agent_id.is_empty() || user_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let result = async {
            save_definition(transaction.as_mut(), definition, &now).await?;

            let presentation = save_presentation_in(
                transaction.as_mut(),
                &target.agent_id,
                user_id,
                change,
                &now,
            )
            .await?;
            let membership = teams::assign_team_on_save_in(
                transaction.as_mut(),
                &target.agent_id,
                user_id,
                definition.system,
                team_id,
                &now,
            )
            .await?;
            Ok(SavedAgentState {
                presentation,
                team_id: membership.team_id,
                role: membership.role,
            })
        }
        .await;
        finish_write(transaction, result).await
    }

    async fn list_teams(&self, user_id: &str) -> TalosResult<Vec<AgentTeamRecord>> {
        self.list_teams_rows(user_id).await
    }

    async fn create_team(
        &self,
        user_id: &str,
        team_id: &str,
        name: &str,
    ) -> TalosResult<AgentTeamRecord> {
        self.create_team_row(user_id, team_id, name).await
    }

    async fn read_agent_membership(
        &self,
        agent_id: &str,
        user_id: &str,
    ) -> TalosResult<AgentMembership> {
        self.read_agent_membership_row(agent_id, user_id).await
    }

    async fn handoff_leader(
        &self,
        user_id: &str,
        leader_id: &str,
        revision: u64,
        successor: Successor<'_>,
    ) -> TalosResult<TeamHandoffOutcome> {
        self.handoff_leader_row(user_id, leader_id, revision, successor)
            .await
    }

    async fn move_agent_team(
        &self,
        user_id: &str,
        agent_id: &str,
        expected_metadata_revision: u64,
        target_team_id: &str,
        successor_agent_id: Option<&str>,
        expected_successor_revision: Option<u64>,
    ) -> TalosResult<TeamMoveOutcome> {
        self.move_agent_team_row(
            user_id,
            agent_id,
            expected_metadata_revision,
            target_team_id,
            successor_agent_id,
            expected_successor_revision,
        )
        .await
    }

    /// Read active user presentation metadata from the unified `agents` row.
    async fn read_agent_presentation(
        &self,
        agent_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<AgentPresentation>> {
        if agent_id.is_empty() || user_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let row = self
            .storage
            .query_opt(
                "SELECT shape, color, material, file_id, model_selection, revision, created_at, updated_at
                 FROM agents
                 WHERE agent_id = ? AND retired = 0
                   AND revision > 0 AND user_id IN ('', ?)",
                &[agent_id, user_id],
            )
            .await?;
        row.as_ref().map(decode_presentation_row).transpose()
    }

    /// Retire one confirmed Agent deletion, clearing user presentation while
    /// retaining the durable Agent identity binding for historical sessions.
    async fn retire_definition(
        &self,
        definition: &AgentDefinitionInfo,
        user_id: &str,
    ) -> TalosResult<()> {
        let mut transaction = self.storage.begin_transaction().await?;
        let result = teams::retire_in(transaction.as_mut(), definition, user_id).await;
        finish_write(transaction, result).await
    }

    async fn query_catalog(
        &self,
        params: AgentCatalogParams,
    ) -> TalosResult<Vec<(String, agent_protocol::CatalogBinding)>> {
        self.query_catalog_rows(params).await
    }

    async fn list_agent_catalog_with_activity(
        &self,
        params: AgentCatalogParams,
        user_id: &str,
    ) -> TalosResult<Vec<AgentCatalogRecord>> {
        self.list_catalog_with_activity_rows(params, user_id).await
    }
}

impl SqliteAgentStore {
    pub(super) async fn check_name(
        transaction: &mut dyn StorageTransaction,
        agent_id: &str,
        name: &str,
    ) -> TalosResult<()> {
        let conflicting = transaction
            .query(
                "SELECT 1 AS occupied
                 FROM agents
                 WHERE retired=0 AND system=0 AND lower(name)=lower(trim(?))
                   AND agent_id<>?
                 LIMIT 1",
                &[name, agent_id],
            )
            .await?;
        if !conflicting.is_empty() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "An Agent with this name already exists on this Computer.",
            ));
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn seed_definitions(&self, definitions: &[AgentDefinitionInfo]) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        for definition in definitions {
            save_definition(tx.as_mut(), definition, "0").await?;
        }
        tx.commit().await
    }
}

async fn save_definition(
    transaction: &mut dyn StorageTransaction,
    value: &AgentDefinitionInfo,
    now: &str,
) -> TalosResult<()> {
    if !value.system {
        SqliteAgentStore::check_name(transaction, &value.agent_id, value.name.trim()).await?;
    }
    let updated = transaction
        .execute(
            "INSERT INTO agents(agent_id,conversation_session_id,name,description,enabled,provider_kind,system,created_at)
             VALUES (?,NULLIF(?,''),?,?,?,?,?,?)
             ON CONFLICT(agent_id) DO UPDATE SET
               name=excluded.name,description=excluded.description,enabled=excluded.enabled
             WHERE agents.retired=0 AND agents.merged_into_agent_id IS NULL
               AND agents.conversation_session_id IS excluded.conversation_session_id
               AND agents.provider_kind=excluded.provider_kind AND agents.system=excluded.system",
            &[
                &value.agent_id,
                value.conversation_session_id.as_deref().unwrap_or(""),
                value.name.trim(),
                &value.description,
                if value.enabled { "1" } else { "0" },
                value.provider_kind.as_str(),
                if value.system { "1" } else { "0" },
                now,
            ],
        )
        .await?;
    if updated != 1 {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Agent identity is already in use or its binding changed.",
        ));
    }
    Ok(())
}

async fn save_presentation_in(
    transaction: &mut dyn StorageTransaction,
    agent_id: &str,
    user_id: &str,
    change: &AgentPresentation,
    now: &str,
) -> TalosResult<AgentPresentation> {
    let has_preset =
        !change.shape.is_empty() && !change.color.is_empty() && change.file_id.is_empty();
    let has_image = !change.file_id.is_empty()
        && change.shape.is_empty()
        && change.color.is_empty()
        && change.material.is_none();
    if !has_preset && !has_image {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Agent presentation must specify either preset shape/color or image fileId.",
        ));
    }
    let expected = i64::try_from(change.revision)
        .map_err(|_| TalosError::new(ErrorCode::InvalidRequest, "Invalid Agent revision."))?;
    let model_json = change
        .model_selection
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| TalosError::internal_with_source("Encode Agent model selection.", error))?
        .unwrap_or_default();
    let updated = {
        let expected_str = expected.to_string();
        transaction
            .execute(
                "UPDATE agents
                 SET user_id=?,
                     shape=NULLIF(?,''),
                     color=NULLIF(?,''),
                     material=NULLIF(?,''),
                     file_id=NULLIF(?,''),
                     model_selection=NULLIF(?,''),
                     created_at=CASE WHEN revision=0 THEN ? ELSE created_at END,
                     revision=revision+1,
                     updated_at=?
                 WHERE agent_id=? AND retired=0
                   AND user_id IN ('', ?) AND revision=?",
                &[
                    user_id,
                    &change.shape,
                    &change.color,
                    change.material.as_deref().unwrap_or_default(),
                    &change.file_id,
                    &model_json,
                    now,
                    now,
                    agent_id,
                    user_id,
                    &expected_str,
                ],
            )
            .await?
    };
    if updated != 1 {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Agent metadata changed; reload it before saving.",
        ));
    }
    let rows = transaction
        .query(
            "SELECT shape, color, material, file_id, model_selection, revision, created_at, updated_at
             FROM agents
             WHERE agent_id = ? AND retired = 0
               AND user_id = ? AND revision > 0",
            &[agent_id, user_id],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| TalosError::internal("Missing Agent presentation receipt."))?;
    decode_presentation_row(row)
}

pub(super) fn decode_presentation_row(row: &talos_storage::Row) -> TalosResult<AgentPresentation> {
    let model_raw = row.opt_non_empty("model_selection");
    let model_selection = model_raw
        .as_deref()
        .map(serde_json::from_str::<Option<talos_types::ModelSelection>>)
        .transpose()
        .map_err(|error| {
            TalosError::internal_with_source("Decode stored Agent model selection.", error)
        })?
        .flatten();
    Ok(AgentPresentation {
        shape: row.get_string("shape").unwrap_or_default(),
        material: row.opt_non_empty("material"),
        color: row.get_string("color").unwrap_or_default(),
        file_id: row.get_string("file_id").unwrap_or_default(),
        model_selection,
        revision: row.req_u64("revision", ERR_METADATA)?,
        created_at: row.req_i64("created_at", ERR_METADATA)?,
        updated_at: row.req_i64("updated_at", ERR_METADATA)?,
    })
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
