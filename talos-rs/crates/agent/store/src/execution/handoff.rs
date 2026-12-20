//! Apply quiesced, owner-scoped upgrade batches. Only committed receipts authorize purge.
use super::*;
use agent_protocol::{HandoffBatch, HandoffReceipt};
use serde_json::Value;
use sha2::{Digest, Sha256};
mod history;
mod session;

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
        let previous: Option<(String, String, String, Vec<u8>)> = sqlx::query_as(
            "SELECT owner,kind,resource_id,digest FROM handoff_receipts WHERE receipt=?",
        )
        .bind(&receipt)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        if let Some((user, source, key, hash)) = previous {
            if user != owner || source != kind || key != id || hash != digest {
                return Err(invalid());
            }
            return Ok(HandoffReceipt { receipt });
        }
        let data: Value = decode(&payload)?;
        // Existing Project and tree imports own their transactions and are idempotent.
        if kind == "project" {
            self.import_project(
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
        } else if kind == "tree" {
            self.import_tree(owner, &id, &data).await?;
        }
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
            match kind.as_str() {
                "project" | "tree" => {}
                "agent" => {
                    sqlx::query("INSERT INTO agent_presentation(user_id,agent_id,shape,color,file_id,model_selection,revision,created_at,updated_at)
                     VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(user_id,agent_id) DO NOTHING")
                    .bind(owner).bind(&id).bind(text(&data,"shape")?).bind(text(&data,"color")?).bind(text(&data,"file")?)
                    .bind(text(&data,"model")?).bind(number(&data,"revision")?).bind(number(&data,"created")?).bind(number(&data,"updated")?)
                    .execute(&mut *tx).await.map_err(database_error)?;
                }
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

    async fn import_tree(&self, owner: &str, id: &str, data: &Value) -> TalosResult<()> {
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
        self.import_subagents(
            &root,
            (number(data, "remote")? != 0).then_some(owner),
            children,
            false,
        )
        .await
    }
}
