//! Agent bindings, name claims and legacy presentation records.
use crate::sqlite_helpers::{encode_json, StorageQueryExt, StorageRowExt};
use agent_protocol::AgentDefinitionObservation;
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::{Row, Storage, StorageTransaction};
use talos_types::{AgentAvatar, AgentMetadata, AgentRef};

const READ_METADATA: &str = "SELECT user_id,node_id,agent_id,avatar_type,avatar_shape,avatar_color,avatar_file_id,model_selection_json,revision AS metadata_revision,created_at AS metadata_created_at,updated_at AS metadata_updated_at FROM legacy_agent_details WHERE user_id=? AND node_id=? AND agent_id=?";
const ERR_METADATA: &str = "Stored Agent metadata is invalid.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMetadataRecord {
    pub user_id: String,
    pub metadata: AgentMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCatalogBinding {
    pub agent_ref: AgentRef,
    pub conversation_session_id: Option<String>,
    pub activity: Option<talos_types::AgentActivity>,
}

mod catalog;
pub use catalog::{AgentCatalogCursor, AgentCatalogPage, AgentCatalogParams};
#[cfg(test)]
#[path = "names_tests.rs"]
mod name_tests;
mod names;
pub use names::AgentNameClaim;

pub struct StorageAgentMetadataStore {
    storage: Arc<dyn Storage>,
}

impl StorageAgentMetadataStore {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self { storage }
    }

    pub async fn read(
        &self,
        user_id: &str,
        target: &AgentRef,
    ) -> TalosResult<Option<AgentMetadataRecord>> {
        self.storage
            .query_opt(READ_METADATA, &[user_id, &target.node_id, &target.agent_id])
            .await?
            .as_ref()
            .map(parse_metadata)
            .transpose()
    }

    pub async fn confirm_import(
        &self,
        user: &str,
        target: &AgentRef,
        revision: u64,
    ) -> TalosResult<()> {
        self.storage.execute("DELETE FROM legacy_agent_details WHERE user_id=? AND node_id=? AND agent_id=? AND revision=?", &[user,&target.node_id,&target.agent_id,&revision.to_string()]).await?;
        Ok(())
    }
    pub async fn save_binding(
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

    /// Retire one confirmed Worker deletion while retaining its historical metadata.
    pub async fn retire_definition(&self, target: &AgentRef) -> TalosResult<()> {
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute(
                "UPDATE agent_bindings SET retired=1,name_key='' WHERE node_id=? AND agent_id=?",
                &[&target.node_id, &target.agent_id],
            )
            .await?;
        transaction
            .execute(
                "DELETE FROM agent_name_reservations WHERE node_id=? AND agent_id=?",
                &[&target.node_id, &target.agent_id],
            )
            .await?;
        transaction.commit().await
    }

    /// Replace one authorized snapshot. Callers must acquire the inventory guard
    /// before reading the Worker and retain it through this commit.
    pub async fn observe(
        &self,
        node_id: &str,
        definitions: &[AgentDefinitionObservation],
    ) -> TalosResult<()> {
        let now = chrono::Utc::now().timestamp().to_string();
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute(
                "UPDATE agent_bindings SET retired=1,name_key='' WHERE node_id=?",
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
        Self::reconcile_name_reservations(transaction.as_mut(), node_id).await?;
        transaction.commit().await
    }
}

async fn upsert_observation(
    transaction: &mut dyn StorageTransaction,
    node_id: &str,
    value: &AgentDefinitionObservation,
    now: &str,
) -> TalosResult<()> {
    if !value.system {
        StorageAgentMetadataStore::check_name(
            transaction,
            node_id,
            &value.agent_id,
            value.name.trim(),
        )
        .await?;
    }
    transaction
        .execute(
            "INSERT INTO agent_bindings(node_id,agent_id,conversation_session_id,name_key,system,retired,created_at)
             VALUES(?,?,?,lower(?),?,0,?)
             ON CONFLICT(node_id,agent_id) DO UPDATE SET conversation_session_id=excluded.conversation_session_id,
               name_key=excluded.name_key,system=excluded.system,retired=0",
            &[node_id,&value.agent_id,value.conversation_session_id.as_deref().unwrap_or(""),
              if value.system { "" } else { value.name.trim() },if value.system {"1"} else {"0"},now],
        )
        .await?;
    Ok(())
}

fn parse_metadata(row: &Row) -> TalosResult<AgentMetadataRecord> {
    let agent_ref = AgentRef {
        node_id: row.req_str("node_id", ERR_METADATA)?,
        agent_id: row.req_str("agent_id", ERR_METADATA)?,
    };
    Ok(AgentMetadataRecord {
        user_id: row.req_str("user_id", ERR_METADATA)?,
        metadata: parse_metadata_fields(row, agent_ref)?,
    })
}

fn parse_metadata_fields(row: &Row, agent_ref: AgentRef) -> TalosResult<AgentMetadata> {
    let avatar = match row.req_str("avatar_type", ERR_METADATA)?.as_str() {
        "preset" => AgentAvatar::Preset {
            shape: row.enum_col("avatar_shape", "Agent avatar shape")?,
            color: row.enum_col("avatar_color", "Agent avatar color")?,
        },
        "image" => AgentAvatar::Image {
            file_id: row.req_str("avatar_file_id", ERR_METADATA)?,
        },
        _ => return Err(TalosError::internal("Stored Agent avatar is invalid.")),
    };
    Ok(AgentMetadata {
        agent_ref,
        avatar,
        model_selection: row
            .opt_json_col("model_selection_json", "Agent model preference")?
            .flatten(),
        metadata_revision: row.req_u64("metadata_revision", ERR_METADATA)?,
        created_at: row.req_i64("metadata_created_at", ERR_METADATA)?,
        updated_at: row.req_i64("metadata_updated_at", ERR_METADATA)?,
    })
}
#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
