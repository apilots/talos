//! Public Computer replicas owned by the authenticated control-plane directory.
use super::SqliteNodeStore;
use crate::sqlite_helpers::{encode_json, storage_error, with_write_tx};
use talos_error::{TalosError, TalosResult};
use talos_types::{NodeInfo, NodeMode, NodeStatus, LOCAL_COMPUTER_ID};

impl SqliteNodeStore {
    /// Update an owner-authorized cached Computer.
    pub async fn confirm_remote_computer(&self, node: &NodeInfo) -> TalosResult<()> {
        with_write_tx(&self.storage, async |tx| upsert(tx, node).await).await
    }
    /// Publish one complete owner directory before SQL filtering, pagination and counts.
    pub async fn replace_remote_computers(
        &self,
        owner: &str,
        nodes: &[NodeInfo],
    ) -> TalosResult<()> {
        let ids = encode_json(
            &nodes.iter().map(|node| &node.node_id).collect::<Vec<_>>(),
            "account Computer directory",
        )?;
        with_write_tx(&self.storage, async |tx| {
            for node in nodes {
                if node.owner_user_id.as_deref() != Some(owner) {
                    return Err(TalosError::authorization_denied());
                }
                upsert(tx, node).await?;
            }
            sqlx::query(
                "DELETE FROM agent_nodes WHERE owner_user_id=? AND node_id<>?
                AND node_id NOT IN (SELECT value FROM json_each(?))",
            )
            .bind(owner)
            .bind(LOCAL_COMPUTER_ID)
            .bind(ids)
            .execute(&mut **tx)
            .await
            .map_err(storage_error("replace the account Computer cache"))?;
            Ok(())
        })
        .await
    }
    pub async fn remove_cached_computer(&self, owner: &str, id: &str) -> TalosResult<()> {
        with_write_tx(&self.storage, async |tx| {
            sqlx::query(
                "DELETE FROM agent_nodes WHERE node_id=? AND owner_user_id=? AND node_id<>?",
            )
            .bind(id)
            .bind(owner)
            .bind(LOCAL_COMPUTER_ID)
            .execute(&mut **tx)
            .await
            .map_err(storage_error("remove a confirmed Computer cache entry"))?;
            Ok(())
        })
        .await
    }
}

async fn upsert(tx: &mut sqlx::SqliteConnection, node: &NodeInfo) -> TalosResult<()> {
    if node.mode != NodeMode::Remote
        || node.owner_user_id.is_none()
        || node.node_id == LOCAL_COMPUTER_ID
    {
        return Err(TalosError::authorization_denied());
    }
    let existing: Option<Option<String>> =
        sqlx::query_scalar("SELECT owner_user_id FROM agent_nodes WHERE node_id=?")
            .bind(&node.node_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error("read Computer cache ownership"))?;
    if let Some(owner) = existing {
        if owner != node.owner_user_id {
            return Err(TalosError::authorization_denied());
        }
    }
    let report = node
        .system_info
        .as_ref()
        .map(|info| encode_json(info, "Computer system report"))
        .transpose()?;
    sqlx::query(
        "INSERT INTO agent_nodes(node_id,owner_user_id,display_name,status,created_at,updated_at,system_info)
        VALUES (?,?,?,?,?,?,?) ON CONFLICT(node_id) DO UPDATE SET display_name=excluded.display_name,
        status=excluded.status,created_at=excluded.created_at,updated_at=excluded.updated_at,system_info=excluded.system_info",
    )
    .bind(&node.node_id)
    .bind(&node.owner_user_id)
    .bind(&node.display_name)
    .bind(match node.status {
        NodeStatus::Enabled => "enabled",
        NodeStatus::Disabled => "disabled",
    })
    .bind(node.created_at)
    .bind(node.updated_at)
    .bind(report)
    .execute(&mut *tx)
    .await
    .map_err(storage_error("write the Server Computer cache"))?;
    Ok(())
}
