mod connector_commands;
pub(crate) use connector_commands::CommandCheckpoint;
pub(crate) mod devices;
mod route_bindings;
mod route_cleanup;
mod route_schema;

pub use route_schema::{
    inspect_route_database_read_only, run_route_migrations, ClaimCleanupResult, CleanupJobState,
    CleanupReason, QuotaUsage, RecoverDrainingResult, ReserveBindingInput, ReserveBindingResult,
    RouteBindingState, StoredCleanupJob, StoredRouteBinding, ROUTE_SCHEMA_VERSION,
};

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use sqlx::sqlite::{SqliteConnectOptions, SqliteRow};
use sqlx::{Connection, Row, SqliteConnection};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::{encode_json, opt_encode_json, sqlite_str_enum, storage_error, SqliteRowExt};
use talos_types::{NodeHealth, NodeStatus, NodeSystemInfo};

pub const CONNECTIONS_INIT_SQL: &str =
    include_str!("../../../../../conf/migrations/connections/0001_init.sql");

const FORBIDDEN_TABLES: &[&str] = &[
    "sessions",
    "execution_sessions",
    "session_display",
    "projects",
    "project_details",
    "agents",
    "agent_bindings",
    "agent_presentation",
    "agent_events",
    "worker_event_projection",
    "managed_workers",
    "managed_worker_deletions",
    "pending_handoffs",
    "dream_jobs",
    "memory_entries",
    "users",
    "user_tokens",
    "bindings",
    "sync_bindings",
    "sync_identity",
    "sync_account_preferences",
    "automation_native_job_controls",
    "resource_revisions",
    "files",
    "turn_usage",
];

const NODE_COLUMNS: &str = "node_id, owner_user_id, display_name, status, health, \
    credential_hash, credential_expires_at, lease_token_hash, lease_expires_at, \
    last_heartbeat_at, system_info, created_at, updated_at, revoked";

/// Inspect an existing Connections SQLite file strictly read-only before any RW/WAL pool opens.
/// Rejects legacy schemas, business tables, and unexpected migration versions without creating WAL sidecars.
pub async fn inspect_database_read_only(db_path: &Path) -> TalosResult<()> {
    let exists = db_path.try_exists().map_err(|error| {
        TalosError::internal_with_source("Inspect connections database path.", error)
    })?;
    if !exists {
        return Ok(());
    }
    let mut conn = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(db_path)
            .read_only(true),
    )
    .await
    .map_err(storage_error("open connections database read-only"))?;
    let inspection = inspect_connection(&mut conn).await;
    let closed = conn.close().await.map_err(storage_error(
        "close read-only connections database connection",
    ));
    inspection?;
    closed?;
    Ok(())
}

async fn inspect_connection(conn: &mut SqliteConnection) -> TalosResult<bool> {
    let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *conn)
        .await
        .map_err(storage_error("inspect connections database user_version"))?;

    let has_migrations_table: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations')",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(storage_error("inspect connections migration ledger"))?;
    if has_migrations_table {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Legacy or business database migration ledger cannot be opened by Talos Connections. Start with a fresh connections database.",
        ));
    }

    let existing_tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master \
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name <> '_sqlx_migrations'",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(storage_error("inspect connections database tables"))?;

    if existing_tables
        .iter()
        .any(|name| FORBIDDEN_TABLES.contains(&name.as_str()))
    {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Legacy or business database cannot be opened by Talos Connections. Start with a fresh connections database.",
        ));
    }

    let has_agent_nodes = existing_tables.iter().any(|name| name == "agent_nodes");
    let valid_version = if has_agent_nodes {
        user_version == 1
    } else {
        user_version == 0
    };
    if !valid_version {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Legacy or incompatible database version cannot be opened by Talos Connections. Start with a fresh connections database.",
        ));
    }
    if has_agent_nodes {
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('agent_nodes')")
                .fetch_all(&mut *conn)
                .await
                .map_err(storage_error("inspect connections agent_nodes columns"))?;
        if columns
            .iter()
            .any(|col| matches!(col.as_str(), "mode" | "managed_worker_phase"))
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Legacy agent_nodes schema cannot be opened by Talos Connections. Start with a fresh connections database.",
            ));
        }
        let snapshots: Vec<String> =
            sqlx::query_scalar("SELECT system_info FROM agent_nodes WHERE system_info IS NOT NULL")
                .fetch_all(&mut *conn)
                .await
                .map_err(storage_error("inspect connections agent_nodes system_info"))?;
        for raw in snapshots {
            if serde_json::from_str::<NodeSystemInfo>(&raw).is_err() {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Unsupported stored system_info snapshot in Connections database. Back up your data and start with a fresh connections database.",
                ));
            }
        }
    }

    Ok(has_agent_nodes)
}

/// Initialize the dedicated Talos Connections SQLite schema.
/// Rejects legacy or business databases before running any DDL or write.
pub async fn run_migrations(pool: &sqlx::SqlitePool) -> TalosResult<()> {
    let mut conn = pool
        .acquire()
        .await
        .map_err(storage_error("acquire connections database connection"))?;
    if inspect_connection(&mut conn).await? {
        return Ok(());
    }

    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *conn)
        .await
        .map_err(storage_error("begin connections schema migration"))?;
    if let Err(err) = sqlx::raw_sql(CONNECTIONS_INIT_SQL)
        .execute(&mut *conn)
        .await
    {
        let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
        return Err(storage_error("initialize connections schema")(err));
    }
    if let Err(err) = sqlx::query("COMMIT").execute(&mut *conn).await {
        let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
        return Err(storage_error("commit connections schema")(err));
    }
    Ok(())
}

/// Add the shared Control tables for signed routes only. Legacy deployments
/// retain the original directory schema and Native needs no tunnel journal.
pub async fn run_device_migrations(pool: &sqlx::SqlitePool) -> TalosResult<()> {
    run_migrations(pool).await?;
    let mut conn = pool
        .acquire()
        .await
        .map_err(storage_error("acquire device database connection"))?;
    devices::migrate(&mut conn).await
}

#[derive(Debug, Clone)]
pub struct StoredNode {
    pub node_id: String,
    pub owner_user_id: String,
    pub display_name: String,
    pub status: NodeStatus,
    pub health: NodeHealth,
    pub credential_hash: Option<Vec<u8>>,
    pub credential_expires_at: Option<i64>,
    pub lease_token_hash: Option<Vec<u8>>,
    pub lease_expires_at: Option<i64>,
    pub last_heartbeat_at: Option<i64>,
    pub system_info: Option<NodeSystemInfo>,
    pub created_at: i64,
    pub updated_at: i64,
    pub revoked: bool,
}

#[derive(Clone)]
pub struct ConnectionsStore {
    pool: sqlx::SqlitePool,
    read_count: Arc<AtomicU64>,
    pub(crate) pages: Arc<crate::directory_cache::DirectoryCache>,
}

impl ConnectionsStore {
    pub fn new(pool: sqlx::SqlitePool) -> Self {
        Self {
            pool,
            pages: Arc::default(),
            read_count: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn pool(&self) -> &sqlx::SqlitePool {
        &self.pool
    }

    pub fn read_count(&self) -> u64 {
        self.read_count.load(Ordering::Relaxed)
    }

    pub fn reset_read_count(&self) {
        self.read_count.store(0, Ordering::Relaxed);
    }

    pub async fn insert_node(&self, node: &StoredNode) -> TalosResult<()> {
        let _change = self.pages.changing(&node.owner_user_id);
        let system_info = opt_encode_json(node.system_info.as_ref(), "Computer system info")?;
        let result = sqlx::query(
            "INSERT INTO agent_nodes \
             (node_id, owner_user_id, display_name, status, health, credential_hash, \
              credential_expires_at, lease_token_hash, lease_expires_at, last_heartbeat_at, \
              system_info, created_at, updated_at, revoked) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&node.node_id)
        .bind(&node.owner_user_id)
        .bind(&node.display_name)
        .bind(status_text(node.status))
        .bind(health_text(node.health))
        .bind(node.credential_hash.as_deref())
        .bind(node.credential_expires_at)
        .bind(node.lease_token_hash.as_deref())
        .bind(node.lease_expires_at)
        .bind(node.last_heartbeat_at)
        .bind(system_info)
        .bind(node.created_at)
        .bind(node.updated_at)
        .bind(i64::from(node.revoked))
        .execute(&self.pool)
        .await;

        result.map_err(|err| {
            if is_unique_violation(&err) {
                TalosError::new(
                    ErrorCode::AlreadyExists,
                    "A Computer with this display name already exists.",
                )
                .with_source(err)
            } else {
                storage_error("insert Computer")(err)
            }
        })?;
        Ok(())
    }

    pub async fn get_node(&self, node_id: &str) -> TalosResult<Option<StoredNode>> {
        self.read_count.fetch_add(1, Ordering::Relaxed);
        let row = sqlx::query(&format!(
            "SELECT {NODE_COLUMNS} FROM agent_nodes WHERE node_id = ?"
        ))
        .bind(node_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error("read Computer"))?;
        row.as_ref().map(row_to_stored_node).transpose()
    }

    pub async fn list_owner_nodes(
        &self,
        owner_user_id: &str,
        query: Option<&str>,
        cursor: Option<(i64, String)>,
        limit: usize,
    ) -> TalosResult<(Vec<StoredNode>, Option<(i64, String)>, u64)> {
        let limit = limit.max(1);
        let normalized_query = query.map(str::trim).filter(|s| !s.is_empty());
        let (cursor_created_at, cursor_node_id) = match cursor.as_ref() {
            Some((created_at, node_id)) => (Some(*created_at), Some(node_id.as_str())),
            None => (None, None),
        };

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(storage_error("begin Computer directory read"))?;
        self.read_count.fetch_add(2, Ordering::Relaxed);

        let filter = "owner_user_id = ? AND revoked = 0 \
            AND (? IS NULL OR instr(lower(display_name), lower(?)) > 0)";

        let rows = sqlx::query(&format!(
            "SELECT {NODE_COLUMNS} FROM agent_nodes \
             WHERE {filter} \
               AND (? IS NULL OR created_at < ? OR (created_at = ? AND node_id > ?)) \
             ORDER BY created_at DESC, node_id ASC \
             LIMIT ?"
        ))
        .bind(owner_user_id)
        .bind(normalized_query)
        .bind(normalized_query)
        .bind(cursor_created_at)
        .bind(cursor_created_at)
        .bind(cursor_created_at)
        .bind(cursor_node_id)
        .bind((limit + 1) as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(storage_error("list Computers"))?;

        let total: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM agent_nodes WHERE {filter}"))
                .bind(owner_user_id)
                .bind(normalized_query)
                .bind(normalized_query)
                .fetch_one(&mut *tx)
                .await
                .map_err(storage_error("count Computers"))?;

        tx.commit()
            .await
            .map_err(storage_error("commit Computer directory read"))?;

        let mut nodes = rows
            .iter()
            .map(row_to_stored_node)
            .collect::<TalosResult<Vec<_>>>()?;
        let has_more = nodes.len() > limit;
        if has_more {
            nodes.truncate(limit);
        }
        let next_cursor = has_more
            .then(|| {
                nodes
                    .last()
                    .map(|last| (last.created_at, last.node_id.clone()))
            })
            .flatten();

        Ok((nodes, next_cursor, u64::try_from(total).unwrap_or(0)))
    }

    pub async fn rename_node(
        &self,
        owner_user_id: &str,
        node_id: &str,
        display_name: &str,
        now: i64,
    ) -> TalosResult<StoredNode> {
        let _change = self.pages.changing(owner_user_id);
        let rows = sqlx::query(&format!(
            "UPDATE agent_nodes SET display_name = ?, updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revoked = 0 \
             RETURNING {NODE_COLUMNS}"
        ))
        .bind(display_name)
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|err| {
            if is_unique_violation(&err) {
                TalosError::new(
                    ErrorCode::AlreadyExists,
                    "A Computer with this display name already exists.",
                )
                .with_source(err)
            } else {
                storage_error("rename Computer")(err)
            }
        })?;

        rows.into_iter()
            .next()
            .as_ref()
            .ok_or_else(not_found)
            .and_then(row_to_stored_node)
    }

    pub async fn set_status(
        &self,
        owner_user_id: &str,
        node_id: &str,
        status: NodeStatus,
        now: i64,
    ) -> TalosResult<StoredNode> {
        let _change = self.pages.changing(owner_user_id);
        let disabled = status == NodeStatus::Disabled;
        let rows = sqlx::query(&format!(
            "UPDATE agent_nodes SET \
                status = ?, \
                lease_token_hash = CASE WHEN ? THEN NULL ELSE lease_token_hash END, \
                lease_expires_at = CASE WHEN ? THEN NULL ELSE lease_expires_at END, \
                health = CASE WHEN ? THEN 'unknown' ELSE health END, \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revoked = 0 \
             RETURNING {NODE_COLUMNS}"
        ))
        .bind(status_text(status))
        .bind(disabled)
        .bind(disabled)
        .bind(disabled)
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error("set Computer status"))?;

        rows.into_iter()
            .next()
            .as_ref()
            .ok_or_else(not_found)
            .and_then(row_to_stored_node)
    }

    pub async fn rotate_credential(
        &self,
        owner_user_id: &str,
        node_id: &str,
        credential_hash: &[u8],
        expires_at: i64,
        now: i64,
    ) -> TalosResult<()> {
        let _change = self.pages.changing(owner_user_id);
        let result = sqlx::query(
            "UPDATE agent_nodes SET \
                credential_hash = ?, \
                credential_expires_at = ?, \
                lease_token_hash = NULL, \
                lease_expires_at = NULL, \
                health = 'unknown', \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revoked = 0",
        )
        .bind(credential_hash)
        .bind(expires_at)
        .bind(now)
        .bind(node_id)
        .bind(owner_user_id)
        .execute(&self.pool)
        .await
        .map_err(storage_error("rotate Computer credential"))?;

        if result.rows_affected() == 0 {
            return Err(not_found());
        }
        Ok(())
    }

    pub async fn save_lease(
        &self,
        node: &StoredNode,
        lease_token_hash: &[u8],
        lease_expires_at: i64,
        system_info: Option<&NodeSystemInfo>,
        replace_system_info: bool,
        now: i64,
    ) -> TalosResult<StoredNode> {
        let _change = self.pages.changing(&node.owner_user_id);
        let encoded_info = if replace_system_info {
            system_info
                .map(|info| encode_json(info, "Computer system info"))
                .transpose()?
        } else {
            None
        };

        let rows = sqlx::query(&format!(
            "UPDATE agent_nodes SET \
                lease_token_hash = ?, \
                lease_expires_at = ?, \
                last_heartbeat_at = ?, \
                health = 'healthy', \
                system_info = COALESCE(?, system_info), \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revoked = 0 \
             RETURNING {NODE_COLUMNS}"
        ))
        .bind(lease_token_hash)
        .bind(lease_expires_at)
        .bind(now)
        .bind(encoded_info)
        .bind(now)
        .bind(&node.node_id)
        .bind(&node.owner_user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error("save Computer lease"))?;

        rows.into_iter()
            .next()
            .as_ref()
            .ok_or_else(not_found)
            .and_then(row_to_stored_node)
    }

    /// Authenticate and persist a live heartbeat in one SQLite statement.
    pub(crate) async fn record_heartbeat(
        &self,
        node_id: &str,
        owner: &str,
        lease_token_hash: &[u8; 32],
        health: NodeHealth,
        now: i64,
    ) -> TalosResult<Option<i64>> {
        let _change = self.pages.changing(owner);
        sqlx::query_scalar(
            "UPDATE agent_nodes SET health = ?, last_heartbeat_at = ?, updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revoked = 0 AND status = 'enabled' \
               AND lease_token_hash = ? AND lease_expires_at > ? RETURNING lease_expires_at",
        )
        .bind(health_text(health))
        .bind(now)
        .bind(now)
        .bind(node_id)
        .bind(owner)
        .bind(lease_token_hash.as_slice())
        .bind(now)
        // Drain RETURNING through SQLITE_DONE before publishing invalidation.
        // Another pool connection can still see the old row at SQLITE_ROW.
        .fetch_all(&self.pool)
        .await
        .map(|rows| rows.into_iter().next())
        .map_err(storage_error("record Computer heartbeat"))
    }

    pub async fn clear_lease(&self, node: &StoredNode, now: i64) -> TalosResult<()> {
        let _change = self.pages.changing(&node.owner_user_id);
        sqlx::query(
            "UPDATE agent_nodes SET \
                lease_token_hash = NULL, \
                lease_expires_at = NULL, \
                health = 'unknown', \
                updated_at = ? \
             WHERE node_id = ? AND owner_user_id = ? AND revoked = 0",
        )
        .bind(now)
        .bind(&node.node_id)
        .bind(&node.owner_user_id)
        .execute(&self.pool)
        .await
        .map_err(storage_error("clear Computer lease"))?;
        Ok(())
    }

    pub async fn revoke_node(&self, owner_user_id: &str, node_id: &str) -> TalosResult<bool> {
        self.revoke_node_at(owner_user_id, node_id, chrono::Utc::now().timestamp())
            .await
    }

    pub async fn revoke_node_at(
        &self,
        owner_user_id: &str,
        node_id: &str,
        now: i64,
    ) -> TalosResult<bool> {
        let _change = self.pages.changing(owner_user_id);
        // The first statement is the node update. Deployments without a route
        // database must still be able to revoke the Computer.
        let mut conn = self
            .pool
            .begin()
            .await
            .map_err(storage_error("begin Computer revocation transaction"))?;
        let value = revoke_node_and_fence_tx(&mut conn, owner_user_id, node_id, now).await?;
        conn.commit()
            .await
            .map_err(storage_error("commit Computer revocation transaction"))?;
        Ok(value)
    }
}

async fn revoke_node_and_fence_tx(
    conn: &mut SqliteConnection,
    owner_user_id: &str,
    node_id: &str,
    now: i64,
) -> TalosResult<bool> {
    let result = sqlx::query(
        "UPDATE agent_nodes SET \
            revoked = 1, \
            status = 'disabled', \
            display_name = '', \
            credential_hash = NULL, \
            credential_expires_at = NULL, \
            lease_token_hash = NULL, \
            lease_expires_at = NULL, \
            last_heartbeat_at = NULL, \
            health = 'unknown', \
            system_info = NULL, \
            created_at = 0, \
            updated_at = 0 \
         WHERE node_id = ? AND owner_user_id = ? AND revoked = 0",
    )
    .bind(node_id)
    .bind(owner_user_id)
    .execute(&mut *conn)
    .await
    .map_err(storage_error("revoke Computer"))?;

    let revoked_now = result.rows_affected() > 0;
    let owner_revoked = if revoked_now {
        true
    } else {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM agent_nodes WHERE node_id = ? AND owner_user_id = ? AND revoked <> 0)",
        )
        .bind(node_id)
        .bind(owner_user_id)
        .fetch_one(&mut *conn)
        .await
        .map_err(storage_error("check revoked Computer owner"))?
    };

    if owner_revoked {
        let route_tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master \
             WHERE type = 'table' AND name IN ('computer_route_bindings', 'computer_route_cleanup_jobs')",
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(storage_error("check route tables during revocation"))?;
        if route_tables == 2 {
            let job_id = format!("cln-{}", uuid::Uuid::new_v4().simple());
            let _ = route_cleanup::fence_and_enqueue_unlink_tx(
                conn,
                owner_user_id,
                node_id,
                &job_id,
                now,
                0,
            )
            .await?;
        }
    }

    Ok(revoked_now)
}

fn row_to_stored_node(row: &SqliteRow) -> TalosResult<StoredNode> {
    Ok(StoredNode {
        node_id: row.col("node_id")?,
        owner_user_id: row.col("owner_user_id")?,
        display_name: row.col("display_name")?,
        status: parse_status(&row.col::<String>("status")?)?,
        health: parse_health(&row.col::<String>("health")?)?,
        credential_hash: row.try_get("credential_hash").map_err(col_err)?,
        credential_expires_at: row.col("credential_expires_at")?,
        lease_token_hash: row.try_get("lease_token_hash").map_err(col_err)?,
        lease_expires_at: row.col("lease_expires_at")?,
        last_heartbeat_at: row.col("last_heartbeat_at")?,
        system_info: row.opt_json_col("system_info")?,
        created_at: row.col("created_at")?,
        updated_at: row.col("updated_at")?,
        revoked: row.bool_col("revoked")?,
    })
}

fn col_err(err: sqlx::Error) -> TalosError {
    storage_error("read Computer column")(err)
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|database| database.is_unique_violation())
}

fn not_found() -> TalosError {
    TalosError::new(ErrorCode::ResourceNotFound, "Computer not found.")
}

sqlite_str_enum!(status_text, parse_status, NodeStatus, "Computer status is invalid", {
    "enabled" => NodeStatus::Enabled,
    "disabled" => NodeStatus::Disabled,
});

sqlite_str_enum!(health_text, parse_health, NodeHealth, "Computer health is invalid", {
    "unknown" => NodeHealth::Unknown,
    "healthy" => NodeHealth::Healthy,
    "degraded" => NodeHealth::Degraded,
});
