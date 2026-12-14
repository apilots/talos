use async_trait::async_trait;
use sqlx::sqlite::SqliteRow;
use talos_error::{ErrorCode, TalosError, TalosResult};

use agent_protocol::{NodeHealth, NodeMode, NodeStatus};

use super::{
    CreateNodeParams, HeartbeatNodeParams, LeaseCheck, ListNodesParams, ManagedWorkerDeletion,
    ManagedWorkerRecord, ManagedWorkerWrite, NodeAuthenticationRecord, NodeListScope,
    NodePageRecord, NodeRecord, RegisterNodeParams, RenameNodeParams, RenewNodeParams,
    RotateCredentialParams, SetNodeStatusParams, UpdateNodeParams,
};
use crate::sqlite_helpers::{
    encode_json, finalize_keyset_page, is_unique_violation, sqlite_str_enum, storage_error,
    with_write_tx, SqliteRowExt,
};

const NODE_COLUMNS: &str = "node_id, owner_user_id, display_name, mode, endpoint, status, credential_hash, credential_expires_at, lease_token_hash, lease_expires_at, last_heartbeat_at, health, created_at, updated_at, system_info, product_owner";

#[async_trait]
pub trait AgentNodeStore: Send + Sync {
    async fn reserve_managed_worker(&self, record: &ManagedWorkerRecord) -> TalosResult<()>;
    async fn has_managed_workers(&self) -> TalosResult<bool>;
    async fn managed_worker(&self, owner: &str) -> TalosResult<Option<ManagedWorkerRecord>>;
    async fn managed_worker_by_node(
        &self,
        node_id: &str,
    ) -> TalosResult<Option<ManagedWorkerRecord>>;
    async fn managed_worker_by_conversation(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<ManagedWorkerRecord>>;
    async fn managed_workers_needing_attention(
        &self,
        idle_before: i64,
    ) -> TalosResult<Vec<ManagedWorkerRecord>>;
    async fn write_managed_worker(
        &self,
        record: &ManagedWorkerRecord,
        expected_generation: u32,
        write: ManagedWorkerWrite,
    ) -> TalosResult<()>;
    async fn record_managed_worker_activity(&self, node_id: &str, now_at: i64) -> TalosResult<()>;
    async fn finalize_managed_worker_deletion(
        &self,
        record: &ManagedWorkerRecord,
        now_at: i64,
    ) -> TalosResult<()>;
    async fn managed_worker_deletion(
        &self,
        owner: &str,
        instance_id: &str,
    ) -> TalosResult<Option<ManagedWorkerDeletion>>;

    async fn upsert_embedded(&self, status: NodeStatus, now_at: i64) -> TalosResult<NodeRecord>;
    async fn create(&self, params: CreateNodeParams) -> TalosResult<NodeRecord>;
    async fn get(&self, node_id: &str) -> TalosResult<Option<NodeRecord>>;
    /// Read fresh credential/lease policy fields without loading the system report.
    async fn get_authentication(
        &self,
        node_id: &str,
    ) -> TalosResult<Option<NodeAuthenticationRecord>>;
    async fn deletion_owner(&self, node_id: &str) -> TalosResult<Option<String>>;
    /// Delete only the registration that was inspected by the caller.
    async fn delete_owned(
        &self,
        node_id: &str,
        owner: &str,
        expected_lease_token_hash: Option<[u8; 32]>,
        now_at: i64,
    ) -> TalosResult<()>;
    async fn list(&self, params: ListNodesParams) -> TalosResult<NodePageRecord>;
    async fn register(&self, params: RegisterNodeParams) -> TalosResult<NodeRecord>;
    async fn renew(&self, params: RenewNodeParams) -> TalosResult<NodeRecord>;
    async fn heartbeat(&self, params: HeartbeatNodeParams) -> TalosResult<NodeRecord>;
    async fn unregister(&self, lease: LeaseCheck) -> TalosResult<()>;
    async fn update(&self, params: UpdateNodeParams) -> TalosResult<NodeRecord>;
    async fn rename(&self, params: RenameNodeParams) -> TalosResult<NodeRecord>;
    async fn set_status(&self, params: SetNodeStatusParams) -> TalosResult<NodeRecord>;
    async fn rotate_credential(&self, params: RotateCredentialParams) -> TalosResult<NodeRecord>;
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
    async fn reserve_managed_worker(&self, record: &ManagedWorkerRecord) -> TalosResult<()> {
        with_write_tx(&self.storage, async |tx| {
            sqlx::query("INSERT INTO agent_nodes(node_id, owner_user_id, display_name, mode, status, created_at, updated_at) VALUES (?, ?, 'Talo', 'remote', 'disabled', ?, ?)")
                .bind(&record.node_id)
                .bind(&record.owner_user_id)
                .bind(record.operation_at)
                .bind(record.operation_at)
                .execute(&mut **tx)
                .await
                .map_err(storage_error("reserve Talo Computer"))?;
            sqlx::query("INSERT INTO managed_workers(instance_id, owner_user_id, node_id, short_id, image, revision, generation, desired, operation, step, home_ready, last_activity_at, operation_at, conversation_session_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
                .bind(&record.instance_id)
                .bind(&record.owner_user_id)
                .bind(&record.node_id)
                .bind(&record.short_id)
                .bind(&record.image)
                .bind(record.revision)
                .bind(record.generation)
                .bind(record.desired)
                .bind(record.operation)
                .bind(record.step)
                .bind(record.home_ready)
                .bind(record.last_activity_at)
                .bind(record.operation_at)
                .bind(&record.conversation_session_id)
                .execute(&mut **tx)
                .await
                .map_err(storage_error("reserve Talo lifecycle"))?;
            Ok(())
        })
        .await
    }

    async fn has_managed_workers(&self) -> TalosResult<bool> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM managed_workers)")
            .fetch_one(self.storage.pool())
            .await
            .map_err(storage_error("check owned Talo resources"))
    }

    async fn managed_worker(&self, owner: &str) -> TalosResult<Option<ManagedWorkerRecord>> {
        sqlx::query_as("SELECT * FROM managed_workers WHERE owner_user_id = ?")
            .bind(owner)
            .fetch_optional(self.storage.pool())
            .await
            .map_err(storage_error("read Talo lifecycle"))
    }

    async fn managed_worker_by_node(
        &self,
        node_id: &str,
    ) -> TalosResult<Option<ManagedWorkerRecord>> {
        sqlx::query_as("SELECT * FROM managed_workers WHERE node_id = ?")
            .bind(node_id)
            .fetch_optional(self.storage.pool())
            .await
            .map_err(storage_error("read managed Computer lifecycle"))
    }

    async fn managed_worker_by_conversation(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<ManagedWorkerRecord>> {
        sqlx::query_as("SELECT * FROM managed_workers WHERE conversation_session_id = ?")
            .bind(session_id)
            .fetch_optional(self.storage.pool())
            .await
            .map_err(storage_error("read Talo conversation binding"))
    }

    async fn managed_workers_needing_attention(
        &self,
        idle_before: i64,
    ) -> TalosResult<Vec<ManagedWorkerRecord>> {
        sqlx::query_as("SELECT * FROM managed_workers WHERE step = 'wait' OR (step <> 'stable' AND error IS NULL) OR (step = 'stable' AND desired = 'running' AND last_activity_at <= ?)")
            .bind(idle_before)
            .fetch_all(self.storage.pool())
            .await
            .map_err(storage_error("scan Talo lifecycles"))
    }

    async fn write_managed_worker(
        &self,
        record: &ManagedWorkerRecord,
        expected_generation: u32,
        write: ManagedWorkerWrite,
    ) -> TalosResult<()> {
        with_write_tx(&self.storage, async |tx| {
            if let ManagedWorkerWrite::Suspend = write {
                super::managed_worker::ensure_node_has_no_active_turn(tx, &record.node_id).await?;
                sqlx::query("UPDATE agent_nodes SET status = 'disabled', lease_token_hash = NULL, lease_expires_at = NULL, health = 'unknown', updated_at = ? WHERE node_id = ?")
                    .bind(record.operation_at)
                    .bind(&record.node_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(storage_error("suspend Talo registration"))?;
            }
            let affected = sqlx::query("UPDATE managed_workers SET image = ?, revision = ?, generation = ?, desired = ?, operation = ?, step = ?, home_ready = ?, last_activity_at = max(last_activity_at, ?), operation_at = ?, error = ? WHERE instance_id = ? AND generation = ?")
                .bind(&record.image)
                .bind(record.revision)
                .bind(record.generation)
                .bind(record.desired)
                .bind(record.operation)
                .bind(record.step)
                .bind(record.home_ready)
                .bind(record.last_activity_at)
                .bind(record.operation_at)
                .bind(&record.error)
                .bind(&record.instance_id)
                .bind(expected_generation)
                .execute(&mut **tx)
                .await
                .map_err(storage_error("checkpoint Talo lifecycle"))?
                .rows_affected();
            if affected != 1 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Talo lifecycle changed.",
                ));
            }
            Ok(())
        })
        .await
    }

    async fn record_managed_worker_activity(&self, node_id: &str, now_at: i64) -> TalosResult<()> {
        let _writer = self.storage.lock_writer().await;
        sqlx::query("UPDATE managed_workers SET last_activity_at = max(last_activity_at, ?) WHERE node_id = ? AND desired = 'running'")
            .bind(now_at)
            .bind(node_id)
            .execute(self.storage.pool())
            .await
            .map_err(storage_error("record Talo activity"))?;
        Ok(())
    }

    async fn finalize_managed_worker_deletion(
        &self,
        record: &ManagedWorkerRecord,
        now_at: i64,
    ) -> TalosResult<()> {
        with_write_tx(&self.storage, async |tx| {
            let affected = sqlx::query("DELETE FROM managed_workers WHERE instance_id = ? AND generation = ? AND step = 'finalize_delete'")
                .bind(&record.instance_id)
                .bind(record.generation)
                .execute(&mut **tx)
                .await
                .map_err(storage_error("release Talo account slot"))?
                .rows_affected();
            if affected != 1 {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Talo lifecycle changed.",
                ));
            }
            super::deletion::delete_registration_in(
                tx,
                &record.node_id,
                &record.owner_user_id,
                /*expected_lease_token_hash*/ None,
                now_at,
            )
            .await?;
            sqlx::query("INSERT INTO managed_worker_deletions(instance_id, owner_user_id, node_id, generation) VALUES (?, ?, ?, ?)")
                .bind(&record.instance_id)
                .bind(&record.owner_user_id)
                .bind(&record.node_id)
                .bind(record.generation)
                .execute(&mut **tx)
                .await
                .map_err(storage_error("retain Talo deletion receipt"))?;
            Ok(())
        })
        .await
    }

    async fn managed_worker_deletion(
        &self,
        owner: &str,
        instance_id: &str,
    ) -> TalosResult<Option<ManagedWorkerDeletion>> {
        sqlx::query_as("SELECT instance_id, node_id, generation FROM managed_worker_deletions WHERE instance_id = ? AND owner_user_id = ?")
            .bind(instance_id)
            .bind(owner)
            .fetch_optional(self.storage.pool())
            .await
            .map_err(storage_error("read Talo deletion receipt"))
    }

    async fn deletion_owner(&self, node_id: &str) -> TalosResult<Option<String>> {
        self.read_deletion_owner(node_id).await
    }
    async fn delete_owned(
        &self,
        node_id: &str,
        owner: &str,
        expected_lease_token_hash: Option<[u8; 32]>,
        now_at: i64,
    ) -> TalosResult<()> {
        self.delete_registration(node_id, owner, expected_lease_token_hash, now_at)
            .await
    }

    async fn upsert_embedded(&self, status: NodeStatus, now_at: i64) -> TalosResult<NodeRecord> {
        with_write_tx(&self.storage, async |transaction| {
            let row = sqlx::query(&format!(
                "INSERT INTO agent_nodes (node_id, owner_user_id, display_name, mode, endpoint, status, created_at, updated_at) VALUES ('embedded', NULL, 'Embedded Agent', 'embedded', NULL, ?, ?, ?) ON CONFLICT(node_id) DO UPDATE SET status = excluded.status, updated_at = excluded.updated_at WHERE agent_nodes.mode = 'embedded' RETURNING {NODE_COLUMNS}"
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

    async fn create(&self, params: CreateNodeParams) -> TalosResult<NodeRecord> {
        with_write_tx(&self.storage, async |transaction| {
            let result = sqlx::query(&format!(
                "INSERT INTO agent_nodes (node_id, owner_user_id, display_name, mode, endpoint, credential_hash, credential_expires_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING {NODE_COLUMNS}"
            ))
            .bind(&params.node_id)
            .bind(&params.owner_user_id)
            .bind(&params.display_name)
            .bind(mode_text(params.mode))
            .bind(&params.endpoint)
            .bind(params.credential_hash.as_ref().map(|hash| hash.as_slice()))
            .bind(params.credential_expires_at)
            .bind(params.now_at)
            .bind(params.now_at)
            .fetch_optional(&mut **transaction)
            .await;
            let row = result.map_err(|error| {
                if is_unique_violation(&error) {
                    TalosError::new(ErrorCode::Conflict, "Agent node already exists").with_source(error)
                } else {
                    storage_error("create Agent node")(error)
                }
            })?;
            row.as_ref()
                .ok_or_else(|| TalosError::internal("Agent node insert returned no row"))
                .and_then(record_from_row)
        })
        .await
    }

    async fn get(&self, node_id: &str) -> TalosResult<Option<NodeRecord>> {
        let row = sqlx::query(&format!(
            "SELECT {NODE_COLUMNS} FROM agent_nodes WHERE node_id = ?"
        ))
        .bind(node_id)
        .fetch_optional(self.storage.pool())
        .await
        .map_err(storage_error("read Agent node"))?;
        row.as_ref().map(record_from_row).transpose()
    }

    async fn get_authentication(
        &self,
        node_id: &str,
    ) -> TalosResult<Option<NodeAuthenticationRecord>> {
        let row = sqlx::query("SELECT node_id, owner_user_id, mode, status, credential_hash, credential_expires_at, lease_token_hash, lease_expires_at FROM agent_nodes WHERE node_id = ?")
            .bind(node_id)
            .fetch_optional(self.storage.pool())
            .await
            .map_err(storage_error("read Agent node authentication"))?;
        row.as_ref().map(authentication_from_row).transpose()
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
        let filter = "(? OR owner_user_id = ? OR (? AND mode = 'embedded')) AND (? IS NULL OR node_id <> ?) AND (? IS NULL OR instr(lower(display_name), lower(?)) > 0) AND (? OR NOT EXISTS (SELECT 1 FROM managed_workers WHERE managed_workers.node_id = agent_nodes.node_id))";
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
        .bind(params.include_managed_workers)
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
                .bind(params.include_managed_workers)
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

    async fn register(&self, params: RegisterNodeParams) -> TalosResult<NodeRecord> {
        let system_info = params
            .system_info
            .as_ref()
            .map(|info| encode_json(info, "Worker system report"))
            .transpose()?;
        with_write_tx(&self.storage, async |transaction| {
            let row = sqlx::query(&format!(
                "UPDATE agent_nodes SET product_owner = ?, system_info = COALESCE(?, system_info), lease_token_hash = ?, lease_expires_at = ?, health = 'unknown', updated_at = ? WHERE node_id = ? AND mode = 'remote' AND status = 'enabled' AND credential_hash = ? AND credential_expires_at > ? AND (product_owner IS NULL OR product_owner = ?) RETURNING {NODE_COLUMNS}"
            ))
            .bind(stored_node_type(params.node_type))
            .bind(system_info)
            .bind(params.lease_token_hash.as_slice())
            .bind(params.lease_expires_at)
            .bind(params.now_at)
            .bind(&params.node_id)
            .bind(params.expected_credential_hash.as_slice())
            .bind(params.now_at)
            .bind(stored_node_type(params.node_type))
            .fetch_optional(&mut **transaction)
            .await
            .map_err(storage_error("register Agent node"))?;
            record_or_expired(row)
        })
        .await
    }

    async fn renew(&self, params: RenewNodeParams) -> TalosResult<NodeRecord> {
        let _writer = self.storage.lock_writer().await;
        let row = sqlx::query(&format!(
            "UPDATE agent_nodes SET lease_expires_at = ?, updated_at = ? WHERE node_id = ? AND status = 'enabled' AND lease_token_hash = ? AND lease_expires_at > ? AND lease_expires_at <= ? AND credential_expires_at >= ? RETURNING {NODE_COLUMNS}"
        ))
        .bind(params.expires_at)
        .bind(params.lease.now_at)
        .bind(&params.lease.node_id)
        .bind(params.lease.token_hash.as_slice())
        .bind(params.lease.now_at)
        .bind(params.expires_at)
        .bind(params.expires_at)
        .fetch_optional(self.storage.pool())
        .await
        .map_err(storage_error("renew Agent node lease"))?;
        record_or_expired(row)
    }

    async fn heartbeat(&self, params: HeartbeatNodeParams) -> TalosResult<NodeRecord> {
        let _writer = self.storage.lock_writer().await;
        let row = sqlx::query(&format!(
            "UPDATE agent_nodes SET last_heartbeat_at = ?, health = ?, updated_at = ? WHERE node_id = ? AND status = 'enabled' AND lease_token_hash = ? AND lease_expires_at > ? RETURNING {NODE_COLUMNS}"
        ))
        .bind(params.lease.now_at)
        .bind(health_text(params.health))
        .bind(params.lease.now_at)
        .bind(&params.lease.node_id)
        .bind(params.lease.token_hash.as_slice())
        .bind(params.lease.now_at)
        .fetch_optional(self.storage.pool())
        .await
        .map_err(storage_error("record Agent node heartbeat"))?;
        record_or_expired(row)
    }

    async fn unregister(&self, lease: LeaseCheck) -> TalosResult<()> {
        let _writer = self.storage.lock_writer().await;
        let changed = sqlx::query(
            "UPDATE agent_nodes SET lease_token_hash = NULL, lease_expires_at = NULL, health = 'unknown', updated_at = ? WHERE node_id = ? AND lease_token_hash = ? AND lease_expires_at > ?",
        )
        .bind(lease.now_at)
        .bind(&lease.node_id)
        .bind(lease.token_hash.as_slice())
        .bind(lease.now_at)
        .execute(self.storage.pool())
        .await
        .map_err(storage_error("unregister Agent node"))?;
        if changed.rows_affected() == 0 {
            return Err(expired());
        }
        Ok(())
    }

    async fn update(&self, params: UpdateNodeParams) -> TalosResult<NodeRecord> {
        with_write_tx(&self.storage, async |transaction| {
            let status = status_text(params.status);
            let disabled = i64::from(params.status == NodeStatus::Disabled);
            let row = sqlx::query(&format!(
                "UPDATE agent_nodes SET display_name = ?, endpoint = ?, status = ?, lease_token_hash = CASE WHEN endpoint IS NOT ? OR ? = 1 THEN NULL ELSE lease_token_hash END, lease_expires_at = CASE WHEN endpoint IS NOT ? OR ? = 1 THEN NULL ELSE lease_expires_at END, health = CASE WHEN endpoint IS NOT ? OR ? = 1 THEN 'unknown' ELSE health END, updated_at = ? WHERE node_id = ? AND mode = 'remote' RETURNING {NODE_COLUMNS}"
            ))
            .bind(&params.display_name)
            .bind(&params.endpoint)
            .bind(status)
            .bind(&params.endpoint)
            .bind(disabled)
            .bind(&params.endpoint)
            .bind(disabled)
            .bind(&params.endpoint)
            .bind(disabled)
            .bind(params.now_at)
            .bind(&params.node_id)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(storage_error("update Agent node"))?;
            record_or_missing(row)
        })
        .await
    }

    async fn rotate_credential(&self, params: RotateCredentialParams) -> TalosResult<NodeRecord> {
        let _writer = self.storage.lock_writer().await;
        let row = sqlx::query(&format!(
            "UPDATE agent_nodes SET credential_hash = ?, credential_expires_at = ?, lease_token_hash = NULL, lease_expires_at = NULL, health = 'unknown', updated_at = ? WHERE node_id = ? AND mode = 'remote' RETURNING {NODE_COLUMNS}"
        ))
        .bind(params.hash.as_slice())
        .bind(params.expires_at)
        .bind(params.now_at)
        .bind(&params.node_id)
        .fetch_optional(self.storage.pool())
        .await
        .map_err(storage_error("rotate Agent node credential"))?;
        record_or_missing(row)
    }

    async fn rename(&self, params: RenameNodeParams) -> TalosResult<NodeRecord> {
        with_write_tx(&self.storage, async |transaction| {
            let row = sqlx::query(&format!(
                "UPDATE agent_nodes SET display_name = ?, updated_at = ? WHERE node_id = ? AND mode = 'remote' RETURNING {NODE_COLUMNS}"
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
            let disabled = params.status == NodeStatus::Disabled;
            let row = sqlx::query(&format!(
                "UPDATE agent_nodes SET status = ?, lease_token_hash = CASE WHEN ? THEN NULL ELSE lease_token_hash END, lease_expires_at = CASE WHEN ? THEN NULL ELSE lease_expires_at END, health = CASE WHEN ? THEN 'unknown' ELSE health END, updated_at = ? WHERE node_id = ? AND mode = 'remote' RETURNING {NODE_COLUMNS}"
            ))
            .bind(status_text(params.status))
            .bind(disabled)
            .bind(disabled)
            .bind(disabled)
            .bind(params.now_at)
            .bind(params.node_id)
            .fetch_optional(&mut **transaction)
            .await
            .map_err(storage_error("set Agent node status"))?;
            record_or_missing(row)
        })
        .await
    }
}

fn record_from_row(row: &SqliteRow) -> TalosResult<NodeRecord> {
    Ok(NodeRecord {
        node_type: row
            .col::<Option<String>>("product_owner")?
            .map(|value| parse_node_type(&value))
            .transpose()?,
        system_info: row.opt_json_col("system_info")?,
        node_id: row.col("node_id")?,
        owner_user_id: row.col("owner_user_id")?,
        display_name: row.col("display_name")?,
        mode: parse_mode(&row.col::<String>("mode")?)?,
        endpoint: row.col("endpoint")?,
        status: parse_status(&row.col::<String>("status")?)?,
        credential_hash: optional_hash(row, "credential_hash")?,
        credential_expires_at: row.col("credential_expires_at")?,
        lease_token_hash: optional_hash(row, "lease_token_hash")?,
        lease_expires_at: row.col("lease_expires_at")?,
        last_heartbeat_at: row.col("last_heartbeat_at")?,
        health: parse_health(&row.col::<String>("health")?)?,
        created_at: row.col("created_at")?,
        updated_at: row.col("updated_at")?,
    })
}

fn authentication_from_row(row: &SqliteRow) -> TalosResult<NodeAuthenticationRecord> {
    Ok(NodeAuthenticationRecord {
        node_id: row.col("node_id")?,
        owner_user_id: row.col("owner_user_id")?,
        mode: parse_mode(&row.col::<String>("mode")?)?,
        status: parse_status(&row.col::<String>("status")?)?,
        credential_hash: optional_hash(row, "credential_hash")?,
        credential_expires_at: row.col("credential_expires_at")?,
        lease_token_hash: optional_hash(row, "lease_token_hash")?,
        lease_expires_at: row.col("lease_expires_at")?,
    })
}

fn optional_hash(row: &SqliteRow, column: &str) -> TalosResult<Option<[u8; 32]>> {
    let raw: Option<Vec<u8>> = row.col(column)?;
    raw.map(|bytes| {
        bytes
            .try_into()
            .map_err(|_| TalosError::internal("Agent node hash has invalid length"))
    })
    .transpose()
}

sqlite_str_enum!(mode_text, parse_mode, NodeMode, "Agent node mode is invalid", {
    "embedded" => NodeMode::Embedded,
    "remote" => NodeMode::Remote,
});

sqlite_str_enum!(status_text, parse_status, NodeStatus, "Agent node status is invalid", {
    "enabled" => NodeStatus::Enabled,
    "disabled" => NodeStatus::Disabled,
});

sqlite_str_enum!(health_text, parse_health, NodeHealth, "Agent node health is invalid", {
    "unknown" => NodeHealth::Unknown,
    "healthy" => NodeHealth::Healthy,
    "degraded" => NodeHealth::Degraded,
});

// The v0.1.19 database migration owns these stored values.
sqlite_str_enum!(stored_node_type, parse_node_type, talos_types::NodeType, "Persisted Worker node type is invalid", {
    "computer" => talos_types::NodeType::Personal,
    "server" => talos_types::NodeType::Managed,
});

fn record_or_expired(row: Option<SqliteRow>) -> TalosResult<NodeRecord> {
    row.as_ref().ok_or_else(expired).and_then(record_from_row)
}

fn record_or_missing(row: Option<SqliteRow>) -> TalosResult<NodeRecord> {
    row.as_ref()
        .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Agent node not found"))
        .and_then(record_from_row)
}

fn expired() -> TalosError {
    TalosError::new(
        ErrorCode::ResourceExpired,
        "Agent node registration is not current",
    )
}
