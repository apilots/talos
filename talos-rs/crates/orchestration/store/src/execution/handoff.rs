//! Apply quiesced, owner-scoped upgrade batches. Only committed receipts authorize purge.
use super::*;
use agent_protocol::{HandoffBatch, HandoffReceipt};
use serde_json::Value;
use sha2::{Digest, Sha256};
mod history;
mod session;
mod usage;

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Worker handoff does not match the bound resource.",
    )
}
fn text<'a>(row: &'a Value, key: &str) -> TalosResult<&'a str> {
    row[key].as_str().ok_or_else(invalid)
}
fn number(row: &Value, key: &str) -> TalosResult<i64> {
    row[key].as_i64().ok_or_else(invalid)
}
fn rows<'a>(row: &'a Value, key: &str) -> TalosResult<&'a [Value]> {
    row[key].as_array().map(Vec::as_slice).ok_or_else(invalid)
}

impl WorkerExecutionStore {
    pub async fn import_handoff(
        &self,
        owner: &str,
        batch: HandoffBatch,
    ) -> TalosResult<HandoffReceipt> {
        let HandoffBatch {
            receipt,
            resource_id: id,
            kind,
            payload,
        } = batch;
        if owner.is_empty() || id.is_empty() || receipt.is_empty() {
            return Err(invalid());
        }
        let digest = Sha256::digest(payload.as_bytes()).to_vec();
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let added=sqlx::query("INSERT INTO handoff_receipts(receipt,owner,kind,resource_id,digest) VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING")
            .bind(&receipt).bind(owner).bind(&kind).bind(&id).bind(&digest).execute(&mut *tx).await.map_err(database_error)?;
        if added.rows_affected() == 0 {
            let found:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM handoff_receipts WHERE receipt=? AND owner=? AND kind=? AND resource_id=? AND digest=?)")
                .bind(&receipt).bind(owner).bind(&kind).bind(&id).bind(&digest).fetch_one(&mut *tx).await.map_err(database_error)?;
            if !found {
                return Err(invalid());
            }
        } else {
            let data: Value = decode(&payload)?;
            match kind.as_str() {
                "project" => {
                    Self::import_project_in(
                        &mut tx,
                        owner,
                        agent_protocol::ProjectDetails {
                            project_id: id.clone(),
                            name: text(&data, "name")?.into(),
                            directory: text(&data, "directory")?.into(),
                            created_at: number(&data, "created")?,
                            updated_at: number(&data, "updated")?,
                        },
                    )
                    .await?;
                }
                "tree" => Self::import_tree(&mut tx, owner, &id, &data).await?,
                "agent" => {
                    sqlx::query("INSERT INTO agents(node_id,agent_id,user_id,shape,color,file_id,model_selection,revision,created_at,updated_at)
                     VALUES('embedded',?,?,?,?,?,?,?,?,?) ON CONFLICT(node_id,agent_id,user_id) WHERE pending=0 DO NOTHING")
                    .bind(&id).bind(owner).bind(text(&data,"shape")?).bind(text(&data,"color")?).bind(text(&data,"file")?)
                    .bind(text(&data,"model")?).bind(number(&data,"revision")?).bind(number(&data,"created")?).bind(number(&data,"updated")?)
                    .execute(&mut *tx).await.map_err(database_error)?;
                }
                "profile_usage" => usage::profile(&mut tx, &data).await?,
                "execution_authority" => usage::authority(self, &mut tx, &id, &data).await?,
                "session" => session::import(&mut tx, owner, &id, &data).await?,
                "timeline" | "automation" | "memory" | "dream" => {
                    history::import(self, &mut tx, &kind, &id, &data).await?
                }
                _ => return Err(invalid()),
            }
        }
        tx.commit().await.map_err(database_error)?;
        Ok(HandoffReceipt { receipt })
    }

    async fn import_tree(
        tx: &mut Transaction<'_, Sqlite>,
        owner: &str,
        id: &str,
        data: &Value,
    ) -> TalosResult<()> {
        let root = AgentSessionContext::from_saved_ids(
            text(data, "agent")?.into(),
            id.into(),
            text(data, "workspace")?.into(),
            text(data, "user")?.into(),
        );
        let children = rows(data, "children")?
            .iter()
            .map(|row| {
                Ok(agent_protocol::ChildSession {
                    subagent: talos_types::SubagentRef {
                        path: text(row, "path")?.parse().map_err(|_| invalid())?,
                        session_id: text(row, "id")?.into(),
                        parent: talos_types::AgentTurnRef::new(
                            text(row, "parent")?,
                            text(row, "turn")?,
                        ),
                    },
                    agent_id: text(row, "agent")?.into(),
                    model_selection: None,
                    created_at: number(row, "created")? as u64,
                    last_activity: number(row, "activity")? as u64,
                })
            })
            .collect::<TalosResult<Vec<_>>>()?;
        Self::import_subagents_in(
            tx,
            &root,
            (number(data, "remote")? != 0).then_some(owner),
            children,
            false,
        )
        .await
    }
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod tests;
