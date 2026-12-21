//! Public Computer replicas owned by the authenticated control-plane directory.
use super::DatabaseAgentNodeStore;
use crate::sqlite_helpers::{encode_json, storage_error, with_write_tx};
use talos_error::{TalosError, TalosResult};
use talos_types::{NodeInfo, NodeMode, NodeStatus};

impl DatabaseAgentNodeStore {
    /// Update an owner-authorized cached Computer that has not been revoked.
    pub async fn confirm_remote_computer(&self, node: &NodeInfo) -> TalosResult<()> {
        with_write_tx(&self.storage, async |tx| upsert(tx, node, false).await).await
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
                upsert(tx, node, true).await?;
            }
            sqlx::query(
                "DELETE FROM agent_nodes WHERE owner_user_id=? AND mode='remote'
                AND revoked=0 AND credential_hash IS NULL AND lease_token_hash IS NULL
                AND NOT EXISTS (SELECT 1 FROM managed_workers w WHERE w.node_id=agent_nodes.node_id)
                AND node_id NOT IN (SELECT value FROM json_each(?))",
            )
            .bind(owner)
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
                "DELETE FROM agent_nodes WHERE node_id=? AND owner_user_id=? AND mode='remote'
                AND revoked=0 AND credential_hash IS NULL AND lease_token_hash IS NULL
                AND NOT EXISTS (SELECT 1 FROM managed_workers w WHERE w.node_id=agent_nodes.node_id)",
            )
            .bind(id)
            .bind(owner)
            .execute(&mut **tx)
            .await
            .map_err(storage_error("remove a confirmed Computer cache entry"))?;
            Ok(())
        })
        .await
    }
}
async fn upsert(
    tx: &mut sqlx::SqliteConnection,
    node: &NodeInfo,
    directory_refresh: bool,
) -> TalosResult<()> {
    if node.mode != NodeMode::Remote || node.owner_user_id.is_none() {
        return Err(TalosError::authorization_denied());
    }
    let existing: Option<(Option<String>, String, i64)> =
        sqlx::query_as("SELECT owner_user_id,mode,revoked FROM agent_nodes WHERE node_id=?")
            .bind(&node.node_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error("read Computer cache ownership"))?;
    if let Some((owner, mode, revoked)) = existing {
        if owner != node.owner_user_id || mode != "remote" {
            return Err(TalosError::authorization_denied());
        }
        if revoked == 1 || (revoked == 2 && !directory_refresh) {
            return Ok(());
        }
    }
    let report = node
        .system_info
        .as_ref()
        .map(|info| encode_json(info, "Worker system report"))
        .transpose()?;
    sqlx::query("INSERT INTO agent_nodes(node_id,owner_user_id,display_name,mode,endpoint,status,created_at,updated_at,system_info)
        VALUES (?,?,?,'remote',?,?,?,?,?) ON CONFLICT(node_id) DO UPDATE SET display_name=excluded.display_name,
        endpoint=excluded.endpoint,status=excluded.status,created_at=excluded.created_at,updated_at=excluded.updated_at,system_info=excluded.system_info,revoked=0
        WHERE agent_nodes.revoked IN (0,2) AND agent_nodes.credential_hash IS NULL AND agent_nodes.lease_token_hash IS NULL
        AND NOT EXISTS (SELECT 1 FROM managed_workers w WHERE w.node_id=excluded.node_id)")
        .bind(&node.node_id).bind(&node.owner_user_id).bind(&node.display_name).bind(&node.endpoint)
        .bind(match node.status {NodeStatus::Enabled=>"enabled",NodeStatus::Disabled=>"disabled"})
        .bind(node.created_at).bind(node.updated_at).bind(report).execute(&mut *tx).await.map_err(storage_error("write the Server Computer cache"))?;
    Ok(())
}
