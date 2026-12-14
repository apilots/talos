//! Product-owned presentation records and redacted Worker observations.
use crate::sqlite_helpers::{encode_json, StorageQueryExt, StorageRowExt};
use agent_protocol::AgentDefinitionObservation;
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::{Row, Storage, StorageTransaction};
use talos_types::{AgentAvatar, AgentMetadata, AgentProviderKind, AgentRef};

const READ_METADATA: &str = "SELECT user_id,node_id,agent_id,avatar_type,avatar_shape,avatar_color,avatar_file_id,model_selection_json,revision AS metadata_revision,created_at AS metadata_created_at,updated_at AS metadata_updated_at FROM agents WHERE user_id=? AND node_id=? AND agent_id=?";
const ERR_METADATA: &str = "Stored Agent metadata is invalid.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMetadataRecord {
    pub user_id: String,
    pub metadata: AgentMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentObservationRecord {
    pub agent_ref: AgentRef,
    pub conversation_session_id: Option<String>,
    pub name: String,
    pub enabled: bool,
    pub provider_kind: AgentProviderKind,
    pub provider_available: bool,
    pub definition_revision: u64,
    pub system: bool,
    pub created_at: i64,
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

    /// Publish one confirmed Worker definition and its presentation in one transaction.
    /// Callers serialize this mutation with full inventory reads for the Computer.
    /// An equal retry leaves a newer, already matching metadata revision intact.
    pub async fn save_definition(
        &self,
        user_id: &str,
        target: &AgentRef,
        definition: &AgentDefinitionObservation,
        expected: Option<u64>,
        avatar: AgentAvatar,
        model_selection: Option<talos_types::ModelSelection>,
    ) -> TalosResult<AgentMetadataRecord> {
        if definition.agent_id != target.agent_id {
            return Err(TalosError::internal(
                "Worker returned an unexpected Agent identity.",
            ));
        }
        let selection_json = encode_json(&model_selection, "Agent model preference")?;
        let now = chrono::Utc::now().timestamp().to_string();
        let (kind, shape, color, file) = match &avatar {
            AgentAvatar::Preset { shape, color } => (
                "preset",
                enum_name(shape)?,
                enum_name(color)?,
                String::new(),
            ),
            AgentAvatar::Image { file_id } => {
                ("image", String::new(), String::new(), file_id.clone())
            }
        };
        let mut transaction = self.storage.begin_transaction().await?;
        upsert_observation(transaction.as_mut(), &target.node_id, definition, &now).await?;
        let changed = match expected {
            None => transaction.execute("INSERT INTO agents(user_id,node_id,agent_id,avatar_type,avatar_shape,avatar_color,avatar_file_id,model_selection_json,revision,created_at,updated_at) VALUES(?,?,?,?,NULLIF(?,''),NULLIF(?,''),NULLIF(?,''),?,1,?,?) ON CONFLICT(user_id,node_id,agent_id) DO NOTHING", &[user_id,&target.node_id,&target.agent_id,kind,&shape,&color,&file,&selection_json,&now,&now]).await?,
            Some(revision) => transaction.execute("UPDATE agents SET avatar_type=?,avatar_shape=NULLIF(?,''),avatar_color=NULLIF(?,''),avatar_file_id=NULLIF(?,''),model_selection_json=?,revision=revision+1,updated_at=? WHERE user_id=? AND node_id=? AND agent_id=? AND revision=?", &[kind,&shape,&color,&file,&selection_json,&now,user_id,&target.node_id,&target.agent_id,&revision.to_string()]).await?,
        };
        let current = transaction
            .query(READ_METADATA, &[user_id, &target.node_id, &target.agent_id])
            .await?
            .first()
            .map(parse_metadata)
            .transpose()?;
        if changed == 0
            && !current.as_ref().is_some_and(|value| {
                expected.is_none_or(|revision| revision < value.metadata.metadata_revision)
                    && value.metadata.avatar == avatar
                    && value.metadata.model_selection == model_selection
            })
        {
            transaction.rollback().await?;
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent metadata changed; reload it before saving.",
            ));
        }
        let current =
            current.ok_or_else(|| TalosError::internal("Saved Agent metadata is missing."))?;
        Self::clear_name_reservation(transaction.as_mut(), target, &definition.name).await?;
        transaction.commit().await?;
        Ok(current)
    }

    /// Retire one confirmed Worker deletion while retaining its historical metadata.
    pub async fn retire_definition(&self, target: &AgentRef) -> TalosResult<()> {
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute(
                "UPDATE agent_definition_observations SET retired=1 WHERE node_id=? AND agent_id=?",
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
                "UPDATE agent_definition_observations SET retired=1 WHERE node_id=?",
                &[node_id],
            )
            .await?;
        for value in definitions {
            upsert_observation(transaction.as_mut(), node_id, value, &now).await?;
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
    transaction
        .execute(
            "INSERT INTO agent_definition_observations(node_id,agent_id,conversation_session_id,name,enabled,provider_kind,provider_available,definition_revision,system,retired,created_at,observed_at)
             VALUES(?,?,?,?,?,?,?,?,?,0,?,?)
             ON CONFLICT(node_id,agent_id) DO UPDATE SET conversation_session_id=excluded.conversation_session_id,
               name=excluded.name,enabled=excluded.enabled,provider_kind=excluded.provider_kind,provider_available=excluded.provider_available,
               definition_revision=excluded.definition_revision,system=excluded.system,retired=0,observed_at=excluded.observed_at",
            &[node_id,&value.agent_id,value.conversation_session_id.as_deref().unwrap_or(""),&value.name,if value.enabled {"1"} else {"0"},&enum_name(&value.provider_kind)?,if value.provider_available {"1"} else {"0"},&value.definition_revision.to_string(),if value.system {"1"} else {"0"},now,now],
        )
        .await?;
    Ok(())
}

fn enum_name<T: serde::Serialize>(value: &T) -> TalosResult<String> {
    serde_json::to_value(value)
        .map_err(|error| {
            TalosError::internal_with_source("Encode Agent presentation value.", error)
        })?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| TalosError::internal("Agent presentation value is invalid."))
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
fn parse_observation(row: &Row) -> TalosResult<AgentObservationRecord> {
    Ok(AgentObservationRecord {
        conversation_session_id: row.opt_non_empty("conversation_session_id"),
        agent_ref: AgentRef {
            node_id: row.req_str("node_id", ERR_METADATA)?,
            agent_id: row.req_str("agent_id", ERR_METADATA)?,
        },
        name: row.req_str("name", ERR_METADATA)?,
        enabled: row.bool_col("enabled"),
        provider_kind: row.enum_col("provider_kind", "Agent provider kind")?,
        provider_available: row.bool_col("provider_available"),
        definition_revision: row.req_u64("definition_revision", ERR_METADATA)?,
        system: row.bool_col("system"),
        created_at: row.req_i64("created_at", ERR_METADATA)?,
    })
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
