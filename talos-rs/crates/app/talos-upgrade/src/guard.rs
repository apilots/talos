//! Read-only legacy schema guard and clean execution database initialization.

use std::path::Path;

use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    Connection, SqliteConnection, SqlitePool,
};
use talos_config::TalosPaths;
use talos_error::{ErrorCode, TalosError, TalosResult};

const FORBIDDEN_TABLES: &[&str] = &[
    "execution_sessions",
    "session_display",
    "project_details",
    "agent_presentation",
    "agent_bindings",
    "agent_events",
    "pending_handoffs",
    "handoff_receipts",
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
    "managed_workers",
    "managed_worker_deletions",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DatabaseInspection {
    pub user_version: i64,
    pub has_sessions: bool,
    pub has_legacy_schema: bool,
}

/// Fail closed with `ErrorCode::Conflict` if the retired `data/worker/execution.sqlite` exists.
pub(crate) fn reject_legacy_execution_file(legacy_path: &Path) -> TalosResult<()> {
    if legacy_path.try_exists().map_err(|error| {
        TalosError::internal_with_source("Inspect legacy execution database.", error)
    })? {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Legacy data/worker/execution.sqlite detected. Back up your data and start with a fresh TALOS_HOME.",
        ));
    }
    Ok(())
}

/// Inspect an open pool read-only and reject legacy schemas or unsupported versions before writes.
pub(crate) async fn guard_pool_against_legacy(pool: &SqlitePool) -> TalosResult<()> {
    let mut conn = pool.acquire().await.map_err(database_error)?;
    let inspection = inspect_connection(&mut conn).await?;
    reject_if_legacy_or_unsupported(&inspection)
}

/// Inspect `worker/execution.sqlite` and `talos.db` read-only before any RW/WAL connection opens.
pub async fn inspect_legacy_database_read_only(paths: &TalosPaths) -> TalosResult<()> {
    reject_legacy_execution_file(&paths.data_dir.join("worker/execution.sqlite"))?;
    let _ = inspect_database_file_read_only(&paths.data_dir.join("talos.db")).await?;
    Ok(())
}

/// Prepare the unified Talos SQLite schema inside `talos.db`, failing closed on legacy data.
pub fn prepare_execution_database(
    path: &Path,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = TalosResult<()>> + Send + '_>> {
    Box::pin(prepare_execution_database_inner(path))
}

async fn inspect_database_file_read_only(path: &Path) -> TalosResult<Option<DatabaseInspection>> {
    let exists = path.try_exists().map_err(|error| {
        TalosError::internal_with_source("Inspect execution database path.", error)
    })?;
    if !exists {
        return Ok(None);
    }
    let mut ro =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(path).read_only(true))
            .await
            .map_err(database_error)?;
    let inspection = inspect_connection(&mut ro).await;
    let closed = ro.close().await.map_err(database_error);
    let inspection = inspection?;
    closed?;
    reject_if_legacy_or_unsupported(&inspection)?;
    Ok(Some(inspection))
}

async fn prepare_execution_database_inner(path: &Path) -> TalosResult<()> {
    reject_legacy_execution_file(&path.with_file_name("worker").join("execution.sqlite"))?;

    if let Some(inspection) = inspect_database_file_read_only(path).await? {
        if inspection.user_version == 1 && inspection.has_sessions {
            return Ok(());
        }
    } else if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                TalosError::internal_with_source("Create execution database directory.", error)
            })?;
        }
    }

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
                .foreign_keys(true)
                .journal_mode(SqliteJournalMode::Wal),
        )
        .await
        .map_err(database_error)?;
    let result = talos_store::migration::run_embedded_migrations(&pool).await;
    pool.close().await;
    result
}

async fn inspect_connection(conn: &mut SqliteConnection) -> TalosResult<DatabaseInspection> {
    let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *conn)
        .await
        .map_err(database_error)?;
    let existing_tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name <> '_sqlx_migrations'",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(database_error)?;
    let has_sessions = existing_tables.iter().any(|name| name == "sessions");
    let has_forbidden_table = existing_tables
        .iter()
        .any(|name| FORBIDDEN_TABLES.contains(&name.as_str()));
    let has_migrations_table: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations')",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(database_error)?;
    let has_legacy_migration = if has_migrations_table {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version != 1)",
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(database_error)?
    } else {
        false
    };
    Ok(DatabaseInspection {
        user_version,
        has_sessions,
        has_legacy_schema: has_forbidden_table
            || has_legacy_migration
            || !(0..=1).contains(&user_version),
    })
}

fn reject_if_legacy_or_unsupported(inspection: &DatabaseInspection) -> TalosResult<()> {
    if inspection.has_legacy_schema {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Legacy database schema detected. Back up your data and start with a fresh TALOS_HOME.",
        ));
    }
    if inspection.user_version == 1 && !inspection.has_sessions {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Unsupported database schema state: execution version 1 without sessions.",
        ));
    }
    if inspection.user_version == 0 && inspection.has_sessions {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Unsupported unversioned sessions table detected. Back up your data and start with a fresh TALOS_HOME.",
        ));
    }
    Ok(())
}

fn database_error(error: sqlx::Error) -> TalosError {
    TalosError::internal_with_source("Inspect or initialize execution database.", error)
}
