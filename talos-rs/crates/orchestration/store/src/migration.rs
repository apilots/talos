use std::path::Path;

use sqlx::SqlitePool;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub const FILE_CATALOG_SQL: &str = "CREATE TABLE IF NOT EXISTS files (
    file_id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT NOT NULL,
    project_id TEXT,
    storage_id TEXT,
    object_key TEXT,
    storage_peer_id TEXT,
    original_filename TEXT NOT NULL,
    mime_type TEXT,
    size_bytes INTEGER,
    status TEXT NOT NULL CHECK (status IN ('uploading', 'ready', 'deleting')),
    metadata_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (storage_id, object_key),
    CHECK (
        (storage_peer_id IS NULL AND storage_id IS NOT NULL AND object_key IS NOT NULL)
        OR (
            length(storage_peer_id) > 0
            AND storage_id IS NULL
            AND object_key IS NULL
            AND status = 'ready'
        )
    ),
    CHECK (
        (status = 'uploading' AND mime_type IS NULL AND size_bytes IS NULL)
        OR (status IN ('ready', 'deleting') AND mime_type IS NOT NULL AND size_bytes IS NOT NULL)
    )
);
CREATE INDEX IF NOT EXISTS idx_files_owner_created ON files(owner_user_id, created_at DESC, file_id DESC);
CREATE INDEX IF NOT EXISTS idx_files_owner_project_created ON files(owner_user_id, project_id, created_at DESC, file_id DESC);
CREATE INDEX IF NOT EXISTS idx_files_status_updated ON files(status, updated_at, file_id);
CREATE TABLE IF NOT EXISTS file_tags (
    file_id TEXT NOT NULL,
    tag TEXT NOT NULL,
    PRIMARY KEY (file_id, tag),
    FOREIGN KEY (file_id) REFERENCES files(file_id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_file_tags_tag_file ON file_tags(tag, file_id);";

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

/// Ensure the local Worker file catalog tables and indexes exist.
pub async fn ensure_worker_file_catalog(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
) -> TalosResult<()> {
    sqlx::Executor::execute(&mut **tx, FILE_CATALOG_SQL)
        .await
        .map_err(apply_migration_error)?;
    Ok(())
}

/// Reconcile the co-located file schema before assembling a product runtime.
/// A local catalog shares the product write lock for Project retirement.
pub async fn configure_local_file_catalog(pool: &SqlitePool, enabled: bool) -> TalosResult<()> {
    let mut tx = pool.begin().await.map_err(apply_migration_error)?;
    if enabled {
        ensure_worker_file_catalog(&mut tx).await?;
    } else if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='files')",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(apply_migration_error)?
    {
        let populated: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM files)
            OR EXISTS(SELECT 1 FROM sessions WHERE binding_json IS NOT NULL)",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(apply_migration_error)?;
        if !populated {
            sqlx::raw_sql("DROP TABLE file_tags; DROP TABLE files")
                .execute(&mut *tx)
                .await
                .map_err(apply_migration_error)?;
        }
    }
    tx.commit().await.map_err(apply_migration_error)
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
