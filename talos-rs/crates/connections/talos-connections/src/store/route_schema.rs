use std::path::Path;

use sqlx::sqlite::{SqliteConnectOptions, SqliteRow};
use sqlx::{Connection, SqliteConnection};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::{sqlite_str_enum, storage_error, SqliteRowExt};

use super::{inspect_database_read_only, run_device_migrations};

pub const ROUTE_SCHEMA_VERSION: i64 = 1;

const CONNECTIONS_ROUTE_EXTENSION_SQL: &str = r#"
CREATE TABLE computer_route_schema (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version INTEGER NOT NULL
);

INSERT INTO computer_route_schema (id, version) VALUES (1, 1);

CREATE TABLE computer_route_bindings (
    node_id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK (revision >= 1),
    allocation_id TEXT NOT NULL,
    allocation_name TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('provisioning', 'starting', 'ready', 'draining', 'retired')),
    tunnel_id TEXT,
    hostname TEXT,
    dns_records_json TEXT NOT NULL DEFAULT '[]',
    connector_incarnation TEXT,
    recovery_capable INTEGER NOT NULL DEFAULT 0 CHECK (recovery_capable IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    last_connected_at INTEGER,
    disconnected_since INTEGER,
    last_activity_at INTEGER,
    activity_generation INTEGER NOT NULL DEFAULT 0,
    pending_work_count INTEGER NOT NULL DEFAULT 0,
    active_work_count INTEGER NOT NULL DEFAULT 0,
    update_handoff_until INTEGER,
    reopen_requested INTEGER NOT NULL DEFAULT 0 CHECK (reopen_requested IN (0, 1))
);

CREATE INDEX computer_route_bindings_owner_state
    ON computer_route_bindings(owner_user_id, state);

CREATE INDEX computer_route_bindings_state
    ON computer_route_bindings(state, node_id);

CREATE TABLE computer_route_cleanup_jobs (
    job_id TEXT PRIMARY KEY NOT NULL,
    node_id TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK (revision >= 1),
    allocation_id TEXT NOT NULL,
    allocation_name TEXT NOT NULL,
    tunnel_id TEXT,
    dns_records_json TEXT NOT NULL DEFAULT '[]',
    reason TEXT NOT NULL CHECK (reason IN (
        'planned_shutdown',
        'disconnected_timeout',
        'never_connected_timeout',
        'unlinked',
        'idle_experiment',
        'abandoned_create'
    )),
    state TEXT NOT NULL CHECK (state IN (
        'pending',
        'claimed',
        'draining_host',
        'deleting_provider',
        'completed',
        'cancelled',
        'stuck'
    )),
    cutoff_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX computer_route_cleanup_jobs_active_node_rev
    ON computer_route_cleanup_jobs(node_id, revision)
    WHERE state NOT IN ('completed', 'cancelled');

CREATE INDEX computer_route_cleanup_jobs_due
    ON computer_route_cleanup_jobs(state, next_retry_at, created_at);
"#;

pub(super) const ROUTE_BINDING_COLUMNS: &str = "node_id, owner_user_id, revision, allocation_id, \
    allocation_name, state, tunnel_id, hostname, dns_records_json, connector_incarnation, \
    recovery_capable, created_at, updated_at, last_connected_at, disconnected_since, \
    last_activity_at, activity_generation, pending_work_count, active_work_count, \
    update_handoff_until, reopen_requested";

pub(super) const CLEANUP_JOB_COLUMNS: &str =
    "job_id, node_id, owner_user_id, revision, allocation_id, \
    allocation_name, tunnel_id, dns_records_json, reason, state, cutoff_at, attempts, \
    next_retry_at, last_error, created_at, updated_at";

const EXPECTED_ROUTE_BINDING_COLS: &[&str] = &[
    "node_id",
    "owner_user_id",
    "revision",
    "allocation_id",
    "allocation_name",
    "state",
    "tunnel_id",
    "hostname",
    "dns_records_json",
    "connector_incarnation",
    "recovery_capable",
    "created_at",
    "updated_at",
    "last_connected_at",
    "disconnected_since",
    "last_activity_at",
    "activity_generation",
    "pending_work_count",
    "active_work_count",
    "update_handoff_until",
    "reopen_requested",
];

const EXPECTED_CLEANUP_JOB_COLS: &[&str] = &[
    "job_id",
    "node_id",
    "owner_user_id",
    "revision",
    "allocation_id",
    "allocation_name",
    "tunnel_id",
    "dns_records_json",
    "reason",
    "state",
    "cutoff_at",
    "attempts",
    "next_retry_at",
    "last_error",
    "created_at",
    "updated_at",
];

/// Read-only inspection for both P9 core compatibility and optional route extension schema.
pub async fn inspect_route_database_read_only(db_path: &Path) -> TalosResult<()> {
    inspect_database_read_only(db_path).await?;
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
    let inspection = inspect_route_extension(&mut conn).await;
    let closed = conn.close().await.map_err(storage_error(
        "close read-only connections database connection",
    ));
    inspection?;
    closed?;
    Ok(())
}

/// Explicit opt-in additive migration for Computer route bindings and cleanup journal.
/// Preserves `PRAGMA user_version = 1` and `agent_nodes` unchanged for P9 compatibility.
pub async fn run_route_migrations(pool: &sqlx::SqlitePool) -> TalosResult<()> {
    run_device_migrations(pool).await?;

    let mut conn = pool
        .acquire()
        .await
        .map_err(storage_error("acquire connections database connection"))?;
    let existing = inspect_route_extension(&mut conn).await?;
    sqlx::query(super::connector_commands::CREATE_COMMAND_JOURNAL)
        .execute(&mut *conn)
        .await
        .map_err(storage_error("initialize connector command journal"))?;
    if existing {
        return Ok(());
    }

    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *conn)
        .await
        .map_err(storage_error("begin route extension migration"))?;
    if let Err(err) = sqlx::raw_sql(CONNECTIONS_ROUTE_EXTENSION_SQL)
        .execute(&mut *conn)
        .await
    {
        let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
        return Err(storage_error("initialize route extension schema")(err));
    }
    if let Err(err) = sqlx::query("COMMIT").execute(&mut *conn).await {
        let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
        return Err(storage_error("commit route extension schema")(err));
    }
    Ok(())
}

async fn inspect_route_extension(conn: &mut SqliteConnection) -> TalosResult<bool> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN \
         ('computer_route_schema', 'computer_route_bindings', 'computer_route_cleanup_jobs')",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(storage_error("inspect route extension tables"))?;

    if tables.is_empty() {
        return Ok(false);
    }

    let has_all = [
        "computer_route_schema",
        "computer_route_bindings",
        "computer_route_cleanup_jobs",
    ]
    .iter()
    .all(|name| tables.iter().any(|t| t == name));
    if !has_all {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Incomplete or unexpected Computer route extension schema in Connections database.",
        ));
    }

    let versions: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM computer_route_schema WHERE id = 1")
            .fetch_all(&mut *conn)
            .await
            .map_err(storage_error("inspect route extension schema version"))?;
    if versions != [ROUTE_SCHEMA_VERSION] {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Unsupported Computer route extension schema version in Connections database.",
        ));
    }

    validate_table_columns(conn, "computer_route_bindings", EXPECTED_ROUTE_BINDING_COLS).await?;
    validate_table_columns(
        conn,
        "computer_route_cleanup_jobs",
        EXPECTED_CLEANUP_JOB_COLS,
    )
    .await?;
    Ok(true)
}

async fn validate_table_columns(
    conn: &mut SqliteConnection,
    table_name: &str,
    expected: &[&str],
) -> TalosResult<()> {
    let cols: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT name FROM pragma_table_info('{table_name}')"
    ))
    .fetch_all(&mut *conn)
    .await
    .map_err(storage_error("inspect route extension columns"))?;
    if !expected
        .iter()
        .all(|col| cols.iter().any(|actual| actual == col))
    {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            format!("Unexpected column shape in {table_name} table."),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteBindingState {
    Provisioning,
    Starting,
    Ready,
    Draining,
    Retired,
}

sqlite_str_enum!(
    route_binding_state_text,
    parse_route_binding_state,
    RouteBindingState,
    "Route binding state is invalid",
    {
        "provisioning" => RouteBindingState::Provisioning,
        "starting" => RouteBindingState::Starting,
        "ready" => RouteBindingState::Ready,
        "draining" => RouteBindingState::Draining,
        "retired" => RouteBindingState::Retired,
    }
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupReason {
    PlannedShutdown,
    DisconnectedTimeout,
    NeverConnectedTimeout,
    Unlinked,
    IdleExperiment,
    AbandonedCreate,
}

sqlite_str_enum!(
    cleanup_reason_text,
    parse_cleanup_reason,
    CleanupReason,
    "Cleanup job reason is invalid",
    {
        "planned_shutdown" => CleanupReason::PlannedShutdown,
        "disconnected_timeout" => CleanupReason::DisconnectedTimeout,
        "never_connected_timeout" => CleanupReason::NeverConnectedTimeout,
        "unlinked" => CleanupReason::Unlinked,
        "idle_experiment" => CleanupReason::IdleExperiment,
        "abandoned_create" => CleanupReason::AbandonedCreate,
    }
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupJobState {
    Pending,
    Claimed,
    DrainingHost,
    DeletingProvider,
    Completed,
    Cancelled,
    Stuck,
}

sqlite_str_enum!(
    cleanup_job_state_text,
    parse_cleanup_job_state,
    CleanupJobState,
    "Cleanup job state is invalid",
    {
        "pending" => CleanupJobState::Pending,
        "claimed" => CleanupJobState::Claimed,
        "draining_host" => CleanupJobState::DrainingHost,
        "deleting_provider" => CleanupJobState::DeletingProvider,
        "completed" => CleanupJobState::Completed,
        "cancelled" => CleanupJobState::Cancelled,
        "stuck" => CleanupJobState::Stuck,
    }
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRouteBinding {
    pub node_id: String,
    pub owner_user_id: String,
    pub revision: u64,
    pub allocation_id: String,
    pub allocation_name: String,
    pub state: RouteBindingState,
    pub tunnel_id: Option<String>,
    pub hostname: Option<String>,
    pub dns_record_ids: Vec<String>,
    pub connector_incarnation: Option<String>,
    pub recovery_capable: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_connected_at: Option<i64>,
    pub disconnected_since: Option<i64>,
    pub last_activity_at: Option<i64>,
    pub activity_generation: u64,
    pub pending_work_count: u64,
    pub active_work_count: u64,
    pub update_handoff_until: Option<i64>,
    pub reopen_requested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCleanupJob {
    pub job_id: String,
    pub node_id: String,
    pub owner_user_id: String,
    pub revision: u64,
    pub allocation_id: String,
    pub allocation_name: String,
    pub tunnel_id: Option<String>,
    pub dns_record_ids: Vec<String>,
    pub reason: CleanupReason,
    pub state: CleanupJobState,
    pub cutoff_at: i64,
    pub attempts: u32,
    pub next_retry_at: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaUsage {
    pub occupied_total: usize,
    pub occupied_owner: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReserveBindingResult {
    Reserved(StoredRouteBinding),
    Existing(StoredRouteBinding),
    OwnerMismatch,
    NodeRevoked,
    QuotaExceeded(QuotaUsage),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimCleanupResult {
    Claimed(Box<StoredCleanupJob>),
    CancelledStale,
    CancelledHostReturned,
    CancelledLiveWork,
    NotPending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoverDrainingResult {
    TransitionedToDeleting(Box<StoredCleanupJob>),
    DeferredLeaseLive,
    DeferredLiveWork,
    CancelledStale,
    NotDueOrNotDraining,
}

#[derive(Debug, Clone)]
pub struct ReserveBindingInput<'a> {
    pub node_id: &'a str,
    pub owner_user_id: &'a str,
    pub allocation_id: &'a str,
    pub allocation_name_fn: fn(&str, u64) -> String,
    pub deployment_effective_max_slots: usize,
    pub per_owner_max_slots: usize,
    pub now: i64,
}

pub(super) fn cleanup_reason_str(reason: CleanupReason) -> &'static str {
    cleanup_reason_text(reason)
}

pub(super) fn cleanup_job_state_str(state: CleanupJobState) -> &'static str {
    cleanup_job_state_text(state)
}

pub(super) fn row_to_route_binding(row: &SqliteRow) -> TalosResult<StoredRouteBinding> {
    let dns_json: String = row.col("dns_records_json")?;
    let dns_record_ids: Vec<String> = serde_json::from_str(&dns_json).map_err(|err| {
        TalosError::internal_with_source("Decode route binding DNS records.", err)
    })?;
    Ok(StoredRouteBinding {
        node_id: row.col("node_id")?,
        owner_user_id: row.col("owner_user_id")?,
        revision: u64::try_from(row.col::<i64>("revision")?).unwrap_or(1),
        allocation_id: row.col("allocation_id")?,
        allocation_name: row.col("allocation_name")?,
        state: parse_route_binding_state(&row.col::<String>("state")?)?,
        tunnel_id: row.col("tunnel_id")?,
        hostname: row.col("hostname")?,
        dns_record_ids,
        connector_incarnation: row.col("connector_incarnation")?,
        recovery_capable: row.bool_col("recovery_capable")?,
        created_at: row.col("created_at")?,
        updated_at: row.col("updated_at")?,
        last_connected_at: row.col("last_connected_at")?,
        disconnected_since: row.col("disconnected_since")?,
        last_activity_at: row.col("last_activity_at")?,
        activity_generation: u64::try_from(row.col::<i64>("activity_generation")?).unwrap_or(0),
        pending_work_count: u64::try_from(row.col::<i64>("pending_work_count")?).unwrap_or(0),
        active_work_count: u64::try_from(row.col::<i64>("active_work_count")?).unwrap_or(0),
        update_handoff_until: row.col("update_handoff_until")?,
        reopen_requested: row.bool_col("reopen_requested")?,
    })
}

pub(super) fn row_to_cleanup_job(row: &SqliteRow) -> TalosResult<StoredCleanupJob> {
    let dns_json: String = row.col("dns_records_json")?;
    let dns_record_ids: Vec<String> = serde_json::from_str(&dns_json)
        .map_err(|err| TalosError::internal_with_source("Decode cleanup job DNS records.", err))?;
    Ok(StoredCleanupJob {
        job_id: row.col("job_id")?,
        node_id: row.col("node_id")?,
        owner_user_id: row.col("owner_user_id")?,
        revision: u64::try_from(row.col::<i64>("revision")?).unwrap_or(1),
        allocation_id: row.col("allocation_id")?,
        allocation_name: row.col("allocation_name")?,
        tunnel_id: row.col("tunnel_id")?,
        dns_record_ids,
        reason: parse_cleanup_reason(&row.col::<String>("reason")?)?,
        state: parse_cleanup_job_state(&row.col::<String>("state")?)?,
        cutoff_at: row.col("cutoff_at")?,
        attempts: u32::try_from(row.col::<i64>("attempts")?).unwrap_or(0),
        next_retry_at: row.col("next_retry_at")?,
        last_error: row.col("last_error")?,
        created_at: row.col("created_at")?,
        updated_at: row.col("updated_at")?,
    })
}
