use std::path::Path;

use sqlx::SqlitePool;
use talos_error::{ErrorCode, TalosError, TalosResult};

static EMBEDDED_MIGRATOR: sqlx::migrate::Migrator =
    sqlx::migrate!("../../../../conf/migrations/sqlite");

pub const FORBIDDEN_TABLES: &[&str] = &[
    "execution_sessions",
    "session_display",
    "project_details",
    "agent_presentation",
    "agent_bindings",
    "agent_events",
    "worker_event_projection",
    "managed_workers",
    "managed_worker_deletions",
    "pending_handoffs",
    "handoff_receipts",
    "dream_jobs",
    "memory_entries",
    "automation_native_job_controls",
    "resource_revisions",
    "users",
    "user_tokens",
    "bindings",
    "sync_identity",
    "sync_bindings",
    "sync_account_preferences",
];

pub fn is_known_embedded_version(version: i64) -> bool {
    EMBEDDED_MIGRATOR
        .iter()
        .any(|migration| migration.version == version)
}

pub fn max_embedded_version() -> i64 {
    EMBEDDED_MIGRATOR
        .iter()
        .map(|migration| migration.version)
        .max()
        .unwrap_or(0)
}

/// Inspect existing schema tables, migration checksums, and target columns read-only.
/// Rejects legacy Agent-ID-only `sessions` schemas before any write or WAL creation.
pub async fn inspect_embedded_schema_read_only(
    conn: &mut sqlx::SqliteConnection,
) -> TalosResult<()> {
    guard_against_legacy_database(conn, &EMBEDDED_MIGRATOR, true).await
}

const INCOMPATIBLE_LEGACY_DB_MESSAGE: &str =
    "Incompatible legacy Talos database detected. Back up your data and start with a fresh TALOS_HOME.";

fn incompatible_legacy_db_error() -> TalosError {
    TalosError::new(ErrorCode::Conflict, INCOMPATIBLE_LEGACY_DB_MESSAGE)
}

/// Reject any existing `agent_nodes.system_info` snapshot that does not match the current `NodeSystemInfo` schema.
pub async fn inspect_agent_node_system_info(conn: &mut sqlx::SqliteConnection) -> TalosResult<()> {
    let has_agent_nodes: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'agent_nodes')",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(apply_migration_error)?;
    if !has_agent_nodes {
        return Ok(());
    }
    let snapshots: Vec<String> =
        sqlx::query_scalar("SELECT system_info FROM agent_nodes WHERE system_info IS NOT NULL")
            .fetch_all(&mut *conn)
            .await
            .map_err(apply_migration_error)?;
    for raw in snapshots {
        if serde_json::from_str::<talos_types::NodeSystemInfo>(&raw).is_err() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Unsupported stored system_info snapshot in Talos database. Back up your data and start with a fresh TALOS_HOME.",
            ));
        }
    }
    Ok(())
}

async fn table_columns(conn: &mut sqlx::SqliteConnection, table: &str) -> TalosResult<Vec<String>> {
    sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
        .fetch_all(&mut *conn)
        .await
        .map_err(apply_migration_error)
}

async fn has_incompatible_target_columns(
    conn: &mut sqlx::SqliteConnection,
    existing_tables: &[String],
    require_provider_column: bool,
) -> TalosResult<bool> {
    for table in ["sessions", "child_sessions", "child_tree_owners"] {
        if !existing_tables.iter().any(|name| name == table) {
            continue;
        }
        let cols = table_columns(conn, table).await?;
        if cols
            .iter()
            .any(|col| matches!(col.as_str(), "agent_id" | "target_kind" | "target_id"))
        {
            return Ok(true);
        }
        if require_provider_column && !cols.iter().any(|col| col == "provider_kind") {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn guard_against_legacy_database(
    conn: &mut sqlx::SqliteConnection,
    migrator: &sqlx::migrate::Migrator,
    require_target_columns: bool,
) -> TalosResult<()> {
    let existing_tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name <> '_sqlx_migrations'",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(apply_migration_error)?;
    if existing_tables
        .iter()
        .any(|name| FORBIDDEN_TABLES.contains(&name.as_str()))
    {
        return Err(incompatible_legacy_db_error());
    }

    if has_incompatible_target_columns(conn, &existing_tables, require_target_columns).await? {
        return Err(incompatible_legacy_db_error());
    }

    let has_ledger: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations')",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(apply_migration_error)?;
    if has_ledger {
        let rows: Vec<(i64, Vec<u8>)> =
            sqlx::query_as("SELECT version, checksum FROM _sqlx_migrations ORDER BY version")
                .fetch_all(&mut *conn)
                .await
                .map_err(apply_migration_error)?;
        if require_target_columns {
            let schema_version: i64 = sqlx::query_scalar("PRAGMA user_version")
                .fetch_one(&mut *conn)
                .await
                .map_err(apply_migration_error)?;
            if schema_version != rows.last().map_or(0, |(version, _)| *version) {
                return Err(incompatible_legacy_db_error());
            }
        }
        // The current user_version can hide a missing earlier migration in
        // databases created by parallel development branches. Only a prefix
        // of the ordered migration set can be upgraded safely.
        let mut expected = migrator
            .iter()
            .filter(|m| m.migration_type.is_up_migration());
        for (version, checksum) in rows {
            let Some(migration) = expected.next() else {
                return Err(incompatible_legacy_db_error());
            };
            if migration.version != version || migration.checksum.as_ref() != checksum.as_slice() {
                return Err(incompatible_legacy_db_error());
            }
        }
    }

    inspect_agent_node_system_info(conn).await?;

    Ok(())
}

/// Applies the embedded immutable Store schema after Storage connects.
pub fn run_embedded_migrations(
    pool: &SqlitePool,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = TalosResult<()>> + Send + 'static>> {
    Box::pin(run_migrator(
        pool.clone(),
        MigratorSource::Static(&EMBEDDED_MIGRATOR),
    ))
}

/// Applies the complete immutable Store schema after Storage connects.
///
/// Application composition must call this before constructing database stores.
/// Storage owns connections only; all production DDL belongs to these migrations.
pub async fn run_migrations(pool: &SqlitePool, migration_dir: &Path) -> TalosResult<()> {
    let migrator = sqlx::migrate::Migrator::new(migration_dir)
        .await
        .map_err(|error| {
            let diagnostic = format!(
                "load store migrations from {}: {error}",
                migration_dir.display()
            );
            TalosError::internal_with_source(
                "Load store migrations; technical details were withheld.",
                error,
            )
            .context(diagnostic)
        })?;
    run_migrator(pool.clone(), MigratorSource::Owned(migrator)).await
}

enum MigratorSource {
    Static(&'static sqlx::migrate::Migrator),
    Owned(sqlx::migrate::Migrator),
}

impl MigratorSource {
    fn as_ref(&self) -> &sqlx::migrate::Migrator {
        match self {
            Self::Static(migrator) => migrator,
            Self::Owned(migrator) => migrator,
        }
    }
}

async fn run_migrator(pool: SqlitePool, migrator: MigratorSource) -> TalosResult<()> {
    let require_target_columns = matches!(migrator, MigratorSource::Static(_));
    {
        let mut conn = pool.acquire().await.map_err(apply_migration_error)?;
        // Run read-only legacy DB guard BEFORE SQLx acquires a write transaction or modifies DDL.
        guard_against_legacy_database(&mut conn, migrator.as_ref(), require_target_columns).await?;
    }

    migrator
        .as_ref()
        .run(&pool)
        .await
        .map_err(apply_migration_error)
}

pub(crate) fn apply_migration_error(
    error: impl std::error::Error + Send + Sync + 'static,
) -> TalosError {
    TalosError::internal_with_source(
        "apply store migrations; technical details were withheld.",
        error,
    )
}

#[cfg(test)]
pub(crate) fn test_migrations_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite")
}

#[cfg(test)]
#[path = "migration_tests.rs"]
mod tests;
