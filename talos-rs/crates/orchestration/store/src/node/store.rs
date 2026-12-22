use async_trait::async_trait;
use sqlx::sqlite::SqliteRow;
use talos_error::{ErrorCode, TalosError, TalosResult};

use agent_protocol::{NodeMode, NodeStatus};

use super::{
    ListNodesParams, NodeListScope, NodePageRecord, NodeRecord, RenameNodeParams,
    SetNodeStatusParams,
};
use crate::sqlite_helpers::{
    finalize_keyset_page, sqlite_str_enum, storage_error, with_write_tx, SqliteRowExt,
};

const NODE_COLUMNS: &str =
    "node_id, owner_user_id, display_name, mode, status, created_at, updated_at, system_info";

#[async_trait]
pub trait AgentNodeStore: Send + Sync {
    async fn upsert_embedded(&self, status: NodeStatus, now_at: i64) -> TalosResult<NodeRecord>;
    async fn get(&self, node_id: &str) -> TalosResult<Option<NodeRecord>>;
    async fn deletion_owner(&self, node_id: &str) -> TalosResult<Option<String>>;
    /// Delete the local registration record for an owner-authorized remote Computer.
    async fn delete_owned(&self, node_id: &str, owner: &str) -> TalosResult<()>;
    async fn list(&self, params: ListNodesParams) -> TalosResult<NodePageRecord>;
    async fn rename(&self, params: RenameNodeParams) -> TalosResult<NodeRecord>;
    async fn set_status(&self, params: SetNodeStatusParams) -> TalosResult<NodeRecord>;
    #[doc(hidden)]
    async fn cache_remote_computer(&self, node: &talos_types::NodeInfo) -> TalosResult<()>;
}

pub struct DatabaseAgentNodeStore {
    pub(super) storage: talos_storage::SqliteStorage,
}

impl DatabaseAgentNodeStore {
    pub fn new(storage: &talos_storage::SqliteStorage) -> Self {
        Self {
            storage: storage.clone(),
        }
    }
}

#[async_trait]
impl AgentNodeStore for DatabaseAgentNodeStore {
    async fn deletion_owner(&self, node_id: &str) -> TalosResult<Option<String>> {
        self.read_deletion_owner(node_id).await
    }

    async fn delete_owned(&self, node_id: &str, owner: &str) -> TalosResult<()> {
        with_write_tx(&self.storage, async |tx| {
            super::deletion::delete_registration_in(tx, node_id, owner).await
        })
        .await
    }

    async fn upsert_embedded(&self, status: NodeStatus, now_at: i64) -> TalosResult<NodeRecord> {
        with_write_tx(&self.storage, async |transaction| {
            let row = sqlx::query(&format!(
                "INSERT INTO agent_nodes (node_id, owner_user_id, display_name, mode, status, created_at, updated_at) VALUES ('embedded', NULL, 'Embedded Agent', 'embedded', ?, ?, ?) ON CONFLICT(node_id) DO UPDATE SET status = excluded.status, updated_at = excluded.updated_at WHERE agent_nodes.mode = 'embedded' RETURNING {NODE_COLUMNS}"
            ))
            .bind(status_text(status))
            .bind(now_at)
            .bind(now_at)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(storage_error("register embedded Agent node"))?;
            row.as_ref()
                .ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::Conflict,
                        "Embedded Agent node identity is occupied",
                    )
                })
                .and_then(record_from_row)
        })
        .await
    }

    async fn get(&self, node_id: &str) -> TalosResult<Option<NodeRecord>> {
        let row = sqlx::query(&format!(
            "SELECT {NODE_COLUMNS} FROM agent_nodes WHERE node_id = ? AND revoked=0"
        ))
        .bind(node_id)
        .fetch_optional(self.storage.pool())
        .await
        .map_err(storage_error("read Agent node"))?;
        row.as_ref().map(record_from_row).transpose()
    }

    async fn list(&self, params: ListNodesParams) -> TalosResult<NodePageRecord> {
        let limit = params.limit.clamp(1, 200) as usize;
        let (all, owner, embedded) = match params.scope {
            NodeListScope::All => (true, None, true),
            NodeListScope::Owner {
                user_id,
                include_embedded,
            } => (false, Some(user_id), include_embedded),
            NodeListScope::Embedded => (false, None, true),
        };
        let filter = "revoked=0 AND (? OR owner_user_id = ? OR (? AND mode = 'embedded')) AND (? IS NULL OR node_id <> ?) AND (? IS NULL OR instr(lower(display_name), lower(?)) > 0)";
        let mut transaction = self
            .storage
            .pool()
            .begin()
            .await
            .map_err(storage_error("begin Agent node directory read"))?;
        let rows = sqlx::query(&format!(
            "SELECT {NODE_COLUMNS} FROM agent_nodes WHERE {filter} AND (? IS NULL OR node_id > ?) ORDER BY node_id LIMIT ?"
        ))
        .bind(all)
        .bind(owner.as_deref())
        .bind(embedded)
        .bind(params.exclude_node_id.as_deref())
        .bind(params.exclude_node_id.as_deref())
        .bind(params.query.as_deref())
        .bind(params.query.as_deref())
        .bind(params.cursor.as_deref())
        .bind(params.cursor.as_deref())
        .bind((limit + 1) as i64)
        .fetch_all(&mut *transaction)
        .await
        .map_err(storage_error("list Agent nodes"))?;
        let total: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM agent_nodes WHERE {filter}"))
                .bind(all)
                .bind(owner.as_deref())
                .bind(embedded)
                .bind(params.exclude_node_id.as_deref())
                .bind(params.exclude_node_id.as_deref())
                .bind(params.query.as_deref())
                .bind(params.query.as_deref())
                .fetch_one(&mut *transaction)
                .await
                .map_err(storage_error("count Agent nodes"))?;
        transaction
            .commit()
            .await
            .map_err(storage_error("complete Agent node directory read"))?;
        let data = rows
            .iter()
            .map(record_from_row)
            .collect::<TalosResult<Vec<_>>>()?;
        let (data, next_cursor) = finalize_keyset_page(data, limit, |node| node.node_id.clone());
        Ok(NodePageRecord {
            data,
            next_cursor,
            total: total as u64,
        })
    }

    async fn rename(&self, params: RenameNodeParams) -> TalosResult<NodeRecord> {
        with_write_tx(&self.storage, async |transaction| {
            let row = sqlx::query(&format!(
                "UPDATE agent_nodes SET display_name = ?, updated_at = ? WHERE node_id = ? AND revoked=0 AND mode = 'remote' RETURNING {NODE_COLUMNS}"
            ))
            .bind(params.display_name)
            .bind(params.now_at)
            .bind(params.node_id)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(storage_error("rename Agent node"))?;
            record_or_missing(row)
        })
        .await
    }

    async fn set_status(&self, params: SetNodeStatusParams) -> TalosResult<NodeRecord> {
        with_write_tx(&self.storage, async |transaction| {
            let row = sqlx::query(&format!(
                "UPDATE agent_nodes SET status = ?, updated_at = ? WHERE node_id = ? AND revoked=0 AND mode = 'remote' RETURNING {NODE_COLUMNS}"
            ))
            .bind(status_text(params.status))
            .bind(params.now_at)
            .bind(params.node_id)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(storage_error("set Agent node status"))?;
            record_or_missing(row)
        })
        .await
    }

    async fn cache_remote_computer(&self, node: &talos_types::NodeInfo) -> TalosResult<()> {
        self.confirm_remote_computer(node).await
    }
}

fn record_from_row(row: &SqliteRow) -> TalosResult<NodeRecord> {
    Ok(NodeRecord {
        node_type: None,
        system_info: row.opt_json_col("system_info")?,
        node_id: row.col("node_id")?,
        owner_user_id: row.col("owner_user_id")?,
        display_name: row.col("display_name")?,
        mode: parse_mode(&row.col::<String>("mode")?)?,
        status: parse_status(&row.col::<String>("status")?)?,
        created_at: row.col("created_at")?,
        updated_at: row.col("updated_at")?,
    })
}

sqlite_str_enum!(parse_mode, NodeMode, "Agent node mode is invalid", {
    "embedded" => NodeMode::Embedded,
    "remote" => NodeMode::Remote,
});

sqlite_str_enum!(status_text, parse_status, NodeStatus, "Agent node status is invalid", {
    "enabled" => NodeStatus::Enabled,
    "disabled" => NodeStatus::Disabled,
});

fn record_or_missing(row: Option<SqliteRow>) -> TalosResult<NodeRecord> {
    row.as_ref()
        .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Agent node not found"))
        .and_then(record_from_row)
}
