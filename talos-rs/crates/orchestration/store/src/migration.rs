use std::path::Path;

use sqlx::SqlitePool;
use talos_error::{ErrorCode, TalosError, TalosResult};

static EMBEDDED_MIGRATOR: sqlx::migrate::Migrator =
    sqlx::migrate!("../../../../conf/migrations/sqlite");

const FORBIDDEN_TABLES: &[&str] = &[
    "execution_sessions",
    "session_display",
    "project_details",
    "agent_presentation",
    "agent_bindings",
    "agent_events",
    "worker_event_projection",
    "managed_workers",
    "pending_handoffs",
    "handoff_receipts",
    "users",
    "user_tokens",
    "bindings",
    "sync_identity",
    "sync_bindings",
    "sync_account_preferences",
];

const INCOMPATIBLE_LEGACY_DB_MESSAGE: &str =
    "Incompatible legacy Talos database detected. Back up your data and start with a fresh TALOS_HOME.";

fn incompatible_legacy_db_error() -> TalosError {
    TalosError::new(ErrorCode::Conflict, INCOMPATIBLE_LEGACY_DB_MESSAGE)
}

async fn guard_against_legacy_database(conn: &mut sqlx::SqliteConnection) -> TalosResult<bool> {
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
        let has_legacy_migration: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version <> 1)")
                .fetch_one(&mut *conn)
                .await
                .map_err(apply_migration_error)?;
        if has_legacy_migration {
            return Err(incompatible_legacy_db_error());
        }
    }

    Ok(has_ledger)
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
    let mut conn = pool.acquire().await.map_err(apply_migration_error)?;

    // Run read-only legacy DB guard BEFORE any write transaction or DDL.
    let has_ledger = guard_against_legacy_database(&mut conn).await?;

    if has_ledger {
        let already_applied: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version = 1 AND success = 1)",
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(apply_migration_error)?;
        if already_applied {
            return Ok(());
        }
    }

    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *conn)
        .await
        .map_err(apply_migration_error)?;
    let apply_result = apply_migrations(&mut conn, migrator.as_ref()).await;
    if let Err(error) = apply_result {
        let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
        return Err(error);
    }
    if let Err(error) = sqlx::query("COMMIT").execute(&mut *conn).await {
        let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
        return Err(apply_migration_error(error));
    }
    Ok(())
}

async fn apply_migrations(
    conn: &mut sqlx::SqliteConnection,
    migrator: &sqlx::migrate::Migrator,
) -> TalosResult<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _sqlx_migrations (
            version BIGINT PRIMARY KEY,
            description TEXT NOT NULL,
            installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            success BOOLEAN NOT NULL,
            checksum BLOB NOT NULL,
            execution_time BIGINT NOT NULL
        )",
    )
    .execute(&mut *conn)
    .await
    .map_err(apply_migration_error)?;
    for migration in migrator.iter() {
        let applied: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version = ? AND success = 1)",
        )
        .bind(migration.version)
        .fetch_one(&mut *conn)
        .await
        .map_err(apply_migration_error)?;
        if applied {
            continue;
        }
        let started = std::time::Instant::now();
        sqlx::Executor::execute(&mut *conn, migration.sql.as_ref())
            .await
            .map_err(apply_migration_error)?;
        let elapsed_ns = i64::try_from(started.elapsed().as_nanos()).unwrap_or(i64::MAX);
        sqlx::query(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
             VALUES (?, ?, 1, ?, ?)",
        )
        .bind(migration.version)
        .bind(migration.description.as_ref())
        .bind(migration.checksum.as_ref())
        .bind(elapsed_ns)
        .execute(&mut *conn)
        .await
        .map_err(apply_migration_error)?;
    }
    Ok(())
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
