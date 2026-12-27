//! Agent bindings, presentation metadata, and name claims.
use agent_protocol::{AgentDefinitionObservation, AgentPresentation};
use async_trait::async_trait;
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::{Storage, StorageTransaction};
use talos_types::AgentRef;

mod merge;
pub use merge::{MergeCleanup, MergeCommit, MergePlan};
mod catalog;
pub use catalog::{AgentCatalogParams, AgentCatalogRecord};
#[cfg(test)]
#[path = "names_tests.rs"]
mod name_tests;
mod names;
pub use names::AgentNameClaim;
pub mod teams;
pub use teams::{
    AgentMembership, AgentTeamRecord, SavedAgentState, TeamHandoffOutcome, TeamMoveOutcome,
    DEFAULT_TEAM_NAME,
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
    async fn merge_cleanup(&self) -> TalosResult<Vec<MergeCleanup>>;
    async fn finish_merge_cleanup(&self, source: &str) -> TalosResult<()>;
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

    async fn save_binding(
        &self,
        target: &AgentRef,
        definition: &AgentDefinitionObservation,
    ) -> TalosResult<()>;

    async fn save_agent(
        &self,
        target: &AgentRef,
        user_id: &str,
        definition: &AgentDefinitionObservation,
        change: &AgentPresentation,
    ) -> TalosResult<AgentPresentation> {
        Ok(self
            .save_agent_with_team(target, user_id, definition, change, None)
            .await?
            .presentation)
    }

    async fn save_agent_with_team(
        &self,
        target: &AgentRef,
        user_id: &str,
        definition: &AgentDefinitionObservation,
        change: &AgentPresentation,
        team_id: Option<&str>,
    ) -> TalosResult<SavedAgentState>;

    async fn ensure_default_team(&self, user_id: &str) -> TalosResult<AgentTeamRecord>;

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

    async fn check_deletable(&self, agent_id: &str, user_id: &str) -> TalosResult<()>;

    async fn handoff_leader_to_existing(
        &self,
        user_id: &str,
        leader_agent_id: &str,
        expected_leader_revision: u64,
        successor_agent_id: &str,
        expected_successor_revision: u64,
    ) -> TalosResult<TeamHandoffOutcome>;

    async fn handoff_leader_to_new(
        &self,
        user_id: &str,
        leader_agent_id: &str,
        expected_leader_revision: u64,
        successor_spec: &talos_types::AgentNewSuccessorSpec,
        successor_definition: &AgentDefinitionObservation,
        successor_change: &AgentPresentation,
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

    async fn save_agent_presentation(
        &self,
        agent_id: &str,
        user_id: &str,
        change: &AgentPresentation,
    ) -> TalosResult<AgentPresentation>;

    async fn retire_definition(&self, target: &AgentRef) -> TalosResult<()>;

    async fn observe(&self, definitions: &[AgentDefinitionObservation]) -> TalosResult<()>;

    async fn query_catalog(
        &self,
        params: AgentCatalogParams,
    ) -> TalosResult<Vec<(String, agent_protocol::CatalogBinding)>>;

    async fn list_agent_catalog_with_activity(
        &self,
        params: AgentCatalogParams,
        user_id: &str,
    ) -> TalosResult<Vec<AgentCatalogRecord>>;

    async fn reserve_name(&self, target: &AgentRef, name: &str) -> TalosResult<AgentNameClaim>;

    async fn release_name(&self, target: &AgentRef, name: &str) -> TalosResult<()>;
}

pub struct SqliteAgentStore {
    storage: Arc<dyn Storage>,
}

impl SqliteAgentStore {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self { storage }
    }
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
    async fn merge_cleanup(&self) -> TalosResult<Vec<MergeCleanup>> {
        self.pending_merge_cleanup().await
    }
    async fn finish_merge_cleanup(&self, source: &str) -> TalosResult<()> {
        self.storage
            .execute(
                "UPDATE agents SET merge_cleanup=NULL WHERE agent_id=? AND pending=0 AND merge_cleanup IS NOT NULL",
                &[source],
            )
            .await?;
        Ok(())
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
        if let Err(error) = merge::commit(tx.as_mut(), user, request, commit).await {
            tx.rollback().await?;
            return Err(error);
        }
        tx.commit().await
    }

    async fn save_binding(
        &self,
        target: &AgentRef,
        definition: &AgentDefinitionObservation,
    ) -> TalosResult<()> {
        if definition.agent_id != target.agent_id {
            return Err(TalosError::internal(
                "Execution runtime returned an unexpected Agent identity.",
            ));
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        if let Err(error) = upsert_observation(transaction.as_mut(), definition, &now).await {
            transaction.rollback().await?;
            return Err(error);
        }
        Self::clear_name_reservation(transaction.as_mut(), target, &definition.name).await?;
        transaction.commit().await
    }

    /// Persist both the confirmed definition binding, user presentation, and Team membership in one transaction.
    async fn save_agent_with_team(
        &self,
        target: &AgentRef,
        user_id: &str,
        definition: &AgentDefinitionObservation,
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
        let saved = match async {
            upsert_observation(transaction.as_mut(), definition, &now).await?;
            Self::clear_name_reservation(transaction.as_mut(), target, &definition.name).await?;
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
        .await
        {
            Ok(saved) => saved,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        transaction.commit().await?;
        Ok(saved)
    }

    async fn ensure_default_team(&self, user_id: &str) -> TalosResult<AgentTeamRecord> {
        self.ensure_default_team_rows(user_id).await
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

    async fn check_deletable(&self, agent_id: &str, user_id: &str) -> TalosResult<()> {
        self.check_deletable_row(agent_id, user_id).await
    }

    async fn handoff_leader_to_existing(
        &self,
        user_id: &str,
        leader_agent_id: &str,
        expected_leader_revision: u64,
        successor_agent_id: &str,
        expected_successor_revision: u64,
    ) -> TalosResult<TeamHandoffOutcome> {
        self.handoff_leader(
            user_id,
            leader_agent_id,
            expected_leader_revision,
            teams::Successor::Existing {
                id: successor_agent_id,
                revision: expected_successor_revision,
            },
        )
        .await
    }

    async fn handoff_leader_to_new(
        &self,
        user_id: &str,
        leader_agent_id: &str,
        expected_leader_revision: u64,
        successor_spec: &talos_types::AgentNewSuccessorSpec,
        successor_definition: &AgentDefinitionObservation,
        successor_change: &AgentPresentation,
    ) -> TalosResult<TeamHandoffOutcome> {
        self.handoff_leader(
            user_id,
            leader_agent_id,
            expected_leader_revision,
            teams::Successor::New {
                spec: successor_spec,
                definition: successor_definition,
                change: successor_change,
            },
        )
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
                "SELECT shape, color, file_id, model_selection, revision, created_at, updated_at
                 FROM agents
                 WHERE agent_id = ? AND pending = 0 AND retired = 0
                   AND revision > 0 AND user_id IN ('', ?)",
                &[agent_id, user_id],
            )
            .await?;
        row.as_ref().map(decode_presentation_row).transpose()
    }

    /// Update presentation metadata on the unified `agents` row with optimistic revision check.
    async fn save_agent_presentation(
        &self,
        agent_id: &str,
        user_id: &str,
        change: &AgentPresentation,
    ) -> TalosResult<AgentPresentation> {
        if agent_id.is_empty() || user_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let saved =
            match save_presentation_in(transaction.as_mut(), agent_id, user_id, change, &now).await
            {
                Ok(saved) => saved,
                Err(error) => {
                    transaction.rollback().await?;
                    return Err(error);
                }
            };
        transaction.commit().await?;
        Ok(saved)
    }

    /// Retire one confirmed Agent deletion, clearing user presentation while
    /// retaining the durable Agent identity binding for historical sessions.
    async fn retire_definition(&self, target: &AgentRef) -> TalosResult<()> {
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute(
                "UPDATE agents
                 SET retired=1,
                     name_key='',
                     user_id='',
                     team_id=NULL,
                     role=NULL,
                     shape=NULL,
                     color=NULL,
                     file_id=NULL,
                     model_selection=NULL,
                     revision=0,
                     updated_at=0
                 WHERE pending=0 AND agent_id=?",
                &[&target.agent_id],
            )
            .await?;
        transaction
            .execute(
                "DELETE FROM agents WHERE pending=1 AND agent_id=?",
                &[&target.agent_id],
            )
            .await?;
        transaction.commit().await
    }

    /// Replace one authorized snapshot. Callers must acquire the inventory guard
    /// before reading the Agent definitions and retain it through this commit.
    async fn observe(&self, definitions: &[AgentDefinitionObservation]) -> TalosResult<()> {
        let now = chrono::Utc::now().timestamp().to_string();
        let active_ids: Vec<&str> = definitions.iter().map(|d| d.agent_id.as_str()).collect();
        let active_ids_json = serde_json::to_string(&active_ids)
            .map_err(|e| TalosError::internal_with_source("Encode observed Agent ids.", e))?;
        let mut transaction = self.storage.begin_transaction().await?;
        // Clear active name keys before upserting so snapshot renames/swaps do not collide,
        // while keeping `retired` intact until missing definitions are retired below.
        transaction
            .execute("UPDATE agents SET name_key='' WHERE pending=0", &[])
            .await?;
        for value in definitions {
            if merge::is_merged(transaction.as_mut(), &value.agent_id).await? {
                continue;
            }
            if let Err(error) = upsert_observation(transaction.as_mut(), value, &now).await {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        transaction
            .execute(
                "UPDATE agents SET retired=1,name_key=''
                 WHERE pending=0
                   AND agent_id NOT IN (SELECT value FROM json_each(?))",
                &[&active_ids_json],
            )
            .await?;
        Self::reconcile_name_reservations(transaction.as_mut()).await?;
        transaction.commit().await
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

    async fn reserve_name(&self, target: &AgentRef, name: &str) -> TalosResult<AgentNameClaim> {
        self.reserve_name_claim(target, name).await
    }

    async fn release_name(&self, target: &AgentRef, name: &str) -> TalosResult<()> {
        self.release_name_claim(target, name).await
    }
}

async fn upsert_observation(
    transaction: &mut dyn StorageTransaction,
    value: &AgentDefinitionObservation,
    now: &str,
) -> TalosResult<()> {
    if !value.system {
        SqliteAgentStore::check_name(transaction, &value.agent_id, value.name.trim()).await?;
    }
    let updated = transaction
        .execute(
            "INSERT INTO agents(agent_id,user_id,conversation_session_id,name_key,system,retired,created_at)
             VALUES (?,'',NULLIF(?,''),lower(?),?,0,?)
             ON CONFLICT(agent_id) WHERE pending=0 DO UPDATE SET
               conversation_session_id=excluded.conversation_session_id,
               name_key=excluded.name_key,
               system=excluded.system,
               retired=0 WHERE agents.merged_into_agent_id IS NULL",
            &[
                &value.agent_id,
                value.conversation_session_id.as_deref().unwrap_or(""),
                if value.system { "" } else { value.name.trim() },
                if value.system { "1" } else { "0" },
                now,
            ],
        )
        .await?;
    if updated != 1 {
        return Err(TalosError::authorization_denied());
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
    let has_image =
        !change.file_id.is_empty() && change.shape.is_empty() && change.color.is_empty();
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
    let updated = if expected == 0 {
        transaction
            .execute(
                "INSERT INTO agents(agent_id,user_id,shape,color,file_id,model_selection,revision,created_at,updated_at)
                 VALUES (?,?,NULLIF(?,''),NULLIF(?,''),NULLIF(?,''),NULLIF(?,''),1,?,?)
                 ON CONFLICT(agent_id) WHERE pending=0 DO UPDATE SET
                   user_id=excluded.user_id,
                   retired=0,
                   shape=excluded.shape,
                   color=excluded.color,
                   file_id=excluded.file_id,
                   model_selection=excluded.model_selection,
                   revision=CASE WHEN agents.retired=1 THEN 1 ELSE agents.revision+1 END,
                   created_at=CASE WHEN agents.created_at=0 OR agents.retired=1 THEN excluded.created_at ELSE agents.created_at END,
                   updated_at=excluded.updated_at
                 WHERE agents.merged_into_agent_id IS NULL AND (agents.retired=1 OR (agents.revision=0 AND agents.user_id IN ('', excluded.user_id)))",
                &[
                    agent_id,
                    user_id,
                    &change.shape,
                    &change.color,
                    &change.file_id,
                    &model_json,
                    now,
                    now,
                ],
            )
            .await?
    } else {
        let expected_str = expected.to_string();
        transaction
            .execute(
                "UPDATE agents
                 SET user_id=?,
                     shape=NULLIF(?,''),
                     color=NULLIF(?,''),
                     file_id=NULLIF(?,''),
                     model_selection=NULLIF(?,''),
                     revision=revision+1,
                     updated_at=?
                 WHERE agent_id=? AND pending=0 AND retired=0
                   AND user_id IN ('', ?) AND revision=?",
                &[
                    user_id,
                    &change.shape,
                    &change.color,
                    &change.file_id,
                    &model_json,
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
            "SELECT shape, color, file_id, model_selection, revision, created_at, updated_at
             FROM agents
             WHERE agent_id = ? AND pending = 0 AND retired = 0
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
