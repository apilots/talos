//! Agent bindings, presentation metadata, and name claims.
use agent_protocol::{AgentDefinitionObservation, AgentPresentation};
use async_trait::async_trait;
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::{Storage, StorageTransaction};
use talos_types::AgentRef;

mod catalog;
pub use catalog::{AgentCatalogParams, AgentCatalogRecord};
#[cfg(test)]
#[path = "names_tests.rs"]
mod name_tests;
mod names;
pub use names::AgentNameClaim;

use crate::sqlite_helpers::{StorageQueryExt, StorageRowExt};

const ERR_METADATA: &str = "Stored Agent metadata is invalid.";

#[async_trait]
pub trait AgentStore: Send + Sync {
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
    ) -> TalosResult<AgentPresentation>;

    async fn read_agent_presentation(
        &self,
        node_id: &str,
        agent_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<AgentPresentation>>;

    async fn save_agent_presentation(
        &self,
        node_id: &str,
        agent_id: &str,
        user_id: &str,
        change: &AgentPresentation,
    ) -> TalosResult<AgentPresentation>;

    async fn retire_definition(&self, target: &AgentRef) -> TalosResult<()>;

    async fn observe(
        &self,
        node_id: &str,
        definitions: &[AgentDefinitionObservation],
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
    async fn save_binding(
        &self,
        target: &AgentRef,
        definition: &AgentDefinitionObservation,
    ) -> TalosResult<()> {
        if definition.agent_id != target.agent_id {
            return Err(TalosError::internal(
                "Worker returned an unexpected Agent identity.",
            ));
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        if let Err(error) =
            upsert_observation(transaction.as_mut(), &target.node_id, definition, &now).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        Self::clear_name_reservation(transaction.as_mut(), target, &definition.name).await?;
        transaction.commit().await
    }

    /// Persist both the confirmed definition binding and user presentation on the unified row in one transaction.
    async fn save_agent(
        &self,
        target: &AgentRef,
        user_id: &str,
        definition: &AgentDefinitionObservation,
        change: &AgentPresentation,
    ) -> TalosResult<AgentPresentation> {
        if definition.agent_id != target.agent_id {
            return Err(TalosError::internal(
                "Worker returned an unexpected Agent identity.",
            ));
        }
        if target.node_id.is_empty() || target.agent_id.is_empty() || user_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let saved = match async {
            upsert_observation(transaction.as_mut(), &target.node_id, definition, &now).await?;
            Self::clear_name_reservation(transaction.as_mut(), target, &definition.name).await?;
            save_presentation_in(
                transaction.as_mut(),
                &target.node_id,
                &target.agent_id,
                user_id,
                change,
                &now,
            )
            .await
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

    /// Read active user presentation metadata from the unified `agents` row.
    async fn read_agent_presentation(
        &self,
        node_id: &str,
        agent_id: &str,
        user_id: &str,
    ) -> TalosResult<Option<AgentPresentation>> {
        if node_id.is_empty() || agent_id.is_empty() || user_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let row = self
            .storage
            .query_opt(
                "SELECT shape, color, file_id, model_selection, revision, created_at, updated_at
                 FROM agents
                 WHERE node_id = ? AND agent_id = ? AND pending = 0 AND retired = 0
                   AND revision > 0 AND user_id IN ('', ?)",
                &[node_id, agent_id, user_id],
            )
            .await?;
        row.as_ref().map(decode_presentation_row).transpose()
    }

    /// Update presentation metadata on the unified `agents` row with optimistic revision check.
    async fn save_agent_presentation(
        &self,
        node_id: &str,
        agent_id: &str,
        user_id: &str,
        change: &AgentPresentation,
    ) -> TalosResult<AgentPresentation> {
        if node_id.is_empty() || agent_id.is_empty() || user_id.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        let saved = match save_presentation_in(
            transaction.as_mut(),
            node_id,
            agent_id,
            user_id,
            change,
            &now,
        )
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

    /// Retire one confirmed Worker deletion while retaining its historical metadata.
    async fn retire_definition(&self, target: &AgentRef) -> TalosResult<()> {
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute(
                "UPDATE agents SET retired=1,name_key='' WHERE pending=0 AND node_id=? AND agent_id=?",
                &[&target.node_id, &target.agent_id],
            )
            .await?;
        transaction
            .execute(
                "DELETE FROM agents WHERE pending=1 AND node_id=? AND agent_id=?",
                &[&target.node_id, &target.agent_id],
            )
            .await?;
        transaction.commit().await
    }

    /// Replace one authorized snapshot. Callers must acquire the inventory guard
    /// before reading the Worker and retain it through this commit.
    async fn observe(
        &self,
        node_id: &str,
        definitions: &[AgentDefinitionObservation],
    ) -> TalosResult<()> {
        let now = chrono::Utc::now().timestamp().to_string();
        let active_ids: Vec<&str> = definitions.iter().map(|d| d.agent_id.as_str()).collect();
        let active_ids_json = serde_json::to_string(&active_ids)
            .map_err(|e| TalosError::internal_with_source("Encode observed Agent ids.", e))?;
        let mut transaction = self.storage.begin_transaction().await?;
        // Clear active name keys before upserting so snapshot renames/swaps do not collide,
        // while keeping `retired` intact until missing definitions are retired below.
        transaction
            .execute(
                "UPDATE agents SET name_key='' WHERE pending=0 AND node_id=?",
                &[node_id],
            )
            .await?;
        for value in definitions {
            if let Err(error) = upsert_observation(transaction.as_mut(), node_id, value, &now).await
            {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        transaction
            .execute(
                "UPDATE agents SET retired=1,name_key=''
                 WHERE pending=0 AND node_id=?
                   AND agent_id NOT IN (SELECT value FROM json_each(?))",
                &[node_id, &active_ids_json],
            )
            .await?;
        Self::reconcile_name_reservations(transaction.as_mut(), node_id).await?;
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
    node_id: &str,
    value: &AgentDefinitionObservation,
    now: &str,
) -> TalosResult<()> {
    if !value.system {
        SqliteAgentStore::check_name(transaction, node_id, &value.agent_id, value.name.trim())
            .await?;
    }
    let updated = transaction
        .execute(
            "INSERT INTO agents(node_id,agent_id,user_id,conversation_session_id,name_key,system,retired,created_at)
             SELECT ?,?,'',NULLIF(?,''),lower(?),?,0,? FROM agent_nodes WHERE node_id=? AND revoked=0
             ON CONFLICT(node_id,agent_id) WHERE pending=0 DO UPDATE SET
               conversation_session_id=excluded.conversation_session_id,
               name_key=excluded.name_key,
               system=excluded.system,
               retired=0,
               user_id=CASE WHEN agents.retired=1 THEN '' ELSE agents.user_id END,
               shape=CASE WHEN agents.retired=1 THEN NULL ELSE agents.shape END,
               color=CASE WHEN agents.retired=1 THEN NULL ELSE agents.color END,
               file_id=CASE WHEN agents.retired=1 THEN NULL ELSE agents.file_id END,
               model_selection=CASE WHEN agents.retired=1 THEN NULL ELSE agents.model_selection END,
               revision=CASE WHEN agents.retired=1 THEN 0 ELSE agents.revision END,
               created_at=CASE WHEN agents.retired=1 THEN excluded.created_at ELSE agents.created_at END,
               updated_at=CASE WHEN agents.retired=1 THEN 0 ELSE agents.updated_at END",
            &[
                node_id,
                &value.agent_id,
                value.conversation_session_id.as_deref().unwrap_or(""),
                if value.system { "" } else { value.name.trim() },
                if value.system { "1" } else { "0" },
                now,
                node_id,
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
    node_id: &str,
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
                "INSERT INTO agents(node_id,agent_id,user_id,shape,color,file_id,model_selection,revision,created_at,updated_at)
                 SELECT ?,?,?,NULLIF(?,''),NULLIF(?,''),NULLIF(?,''),NULLIF(?,''),1,?,?
                 FROM agent_nodes WHERE node_id=? AND revoked=0
                 ON CONFLICT(node_id,agent_id) WHERE pending=0 DO UPDATE SET
                   user_id=excluded.user_id,
                   retired=0,
                   shape=excluded.shape,
                   color=excluded.color,
                   file_id=excluded.file_id,
                   model_selection=excluded.model_selection,
                   revision=CASE WHEN agents.retired=1 THEN 1 ELSE agents.revision+1 END,
                   created_at=CASE WHEN agents.created_at=0 OR agents.retired=1 THEN excluded.created_at ELSE agents.created_at END,
                   updated_at=excluded.updated_at
                 WHERE (agents.retired=1 OR (agents.revision=0 AND agents.user_id IN ('', excluded.user_id)))",
                &[
                    node_id,
                    agent_id,
                    user_id,
                    &change.shape,
                    &change.color,
                    &change.file_id,
                    &model_json,
                    now,
                    now,
                    node_id,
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
                 WHERE node_id=? AND agent_id=? AND pending=0 AND retired=0
                   AND user_id IN ('', ?) AND revision=?
                   AND EXISTS(SELECT 1 FROM agent_nodes n WHERE n.node_id=agents.node_id AND n.revoked=0)",
                &[
                    user_id,
                    &change.shape,
                    &change.color,
                    &change.file_id,
                    &model_json,
                    now,
                    node_id,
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
             WHERE node_id = ? AND agent_id = ? AND pending = 0 AND retired = 0
               AND user_id = ? AND revision > 0",
            &[node_id, agent_id, user_id],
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
