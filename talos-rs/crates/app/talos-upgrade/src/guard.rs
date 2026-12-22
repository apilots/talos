//! Read-only legacy schema guard and clean execution database initialization.

use std::path::Path;

use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode},
    Connection, SqliteConnection, SqlitePool,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DatabaseInspection {
    pub user_version: i64,
    pub has_execution_sessions: bool,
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

/// Prepare the Worker execution tables inside `talos.db`, failing closed on legacy data.
pub async fn prepare_execution_database(path: &Path) -> TalosResult<()> {
    reject_legacy_execution_file(&path.with_file_name("worker").join("execution.sqlite"))?;

    let exists = path.try_exists().map_err(|error| {
        TalosError::internal_with_source("Inspect execution database path.", error)
    })?;
    if exists {
        let mut ro = SqliteConnection::connect_with(
            &SqliteConnectOptions::new().filename(path).read_only(true),
        )
        .await
        .map_err(database_error)?;
        let inspection = inspect_connection(&mut ro).await;
        let closed = ro.close().await.map_err(database_error);
        let inspection = inspection?;
        closed?;
        reject_if_legacy_or_unsupported(&inspection)?;
        if inspection.user_version == 1 && inspection.has_execution_sessions {
            return Ok(());
        }
    } else if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                TalosError::internal_with_source("Create execution database directory.", error)
            })?;
        }
    }

    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal),
    )
    .await
    .map_err(database_error)?;
    let result = initialize_execution_schema(&mut db).await;
    let closed = db.close().await.map_err(database_error);
    result.and(closed)
}

async fn initialize_execution_schema(db: &mut SqliteConnection) -> TalosResult<()> {
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *db)
        .await
        .map_err(database_error)?;
    let result: TalosResult<()> = async {
        let inspection = inspect_connection(db).await?;
        reject_if_legacy_or_unsupported(&inspection)?;
        if inspection.user_version == 1 && inspection.has_execution_sessions {
            return Ok(());
        }
        sqlx::Executor::execute(&mut *db, talos_store::EXECUTION_SCHEMA)
            .await
            .map_err(database_error)?;
        sqlx::Executor::execute(&mut *db, talos_store::EXECUTION_ACTIVATION)
            .await
            .map_err(database_error)?;
        Ok(())
    }
    .await;
    if let Err(error) = result {
        let _ = sqlx::query("ROLLBACK").execute(&mut *db).await;
        return Err(error);
    }
    sqlx::query("COMMIT")
        .execute(&mut *db)
        .await
        .map_err(database_error)?;
    Ok(())
}

async fn inspect_connection(conn: &mut SqliteConnection) -> TalosResult<DatabaseInspection> {
    let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *conn)
        .await
        .map_err(database_error)?;
    let has_execution_sessions: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'execution_sessions')",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(database_error)?;
    let legacy_table: Option<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master
         WHERE type = 'table' AND name IN (
             'agent_events',
             'pending_handoffs',
             'dream_jobs',
             'memory_entries',
             'users',
             'user_tokens',
             'bindings',
             'sync_bindings',
             'sync_identity',
             'sync_account_preferences',
             'automation_native_job_controls',
             'resource_revisions',
             'managed_workers',
             'managed_worker_deletions'
         )
         LIMIT 1",
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(database_error)?;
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
        has_execution_sessions,
        has_legacy_schema: legacy_table.is_some()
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
    if inspection.user_version == 1 && !inspection.has_execution_sessions {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Unsupported database schema state: execution version 1 without execution_sessions.",
        ));
    }
    if inspection.user_version == 0 && inspection.has_execution_sessions {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Unsupported unversioned execution_sessions table detected. Back up your data and start with a fresh TALOS_HOME.",
        ));
    }
    Ok(())
}

fn database_error(error: sqlx::Error) -> TalosError {
    TalosError::internal_with_source("Inspect or initialize execution database.", error)
}
