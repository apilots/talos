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

async fn guard_against_legacy_database(
    conn: &mut sqlx::SqliteConnection,
    migrator: &sqlx::migrate::Migrator,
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

    let has_ledger: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations')",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(apply_migration_error)?;
    if has_ledger {
        let versions: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations")
            .fetch_all(&mut *conn)
            .await
            .map_err(apply_migration_error)?;
        if versions.into_iter().any(|version| {
            !migrator
                .iter()
                .any(|migration| migration.version == version)
        }) {
            return Err(incompatible_legacy_db_error());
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
    {
        let mut conn = pool.acquire().await.map_err(apply_migration_error)?;
        // Run read-only legacy DB guard BEFORE SQLx acquires a write transaction or modifies DDL.
        guard_against_legacy_database(&mut conn, migrator.as_ref()).await?;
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
