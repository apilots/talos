use std::path::Path;

use sqlx::SqlitePool;
use talos_error::{TalosError, TalosResult};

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
    // A later handoff guard can reject the upgrade. Keep the original schema,
    // data and SQLx ledger together so the previous release can still open it.
    let mut transaction = pool.begin().await.map_err(apply_migration_error)?;
    let result: TalosResult<()> = async {
    let ledger: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='_sqlx_migrations')",
    )
    .fetch_one(&mut *transaction)
    .await
    .map_err(apply_migration_error)?;
    let cutover = 202612200001;
    let applied = ledger
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version=? AND success)",
        )
        .bind(cutover)
        .fetch_one(&mut *transaction)
        .await
        .map_err(apply_migration_error)?;
    // A standalone Worker can initialize the current catalog before the first
    // product migration. Preserve remote locations across the immutable scripts
    // that first create the older local-only schema and then replace it.
    let worker_first = !applied && migrator.iter().any(|m| m.version == cutover)
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='execution_sessions')
             AND EXISTS(SELECT 1 FROM pragma_table_info('files') WHERE name='storage_peer_id')",
        ).fetch_one(&mut *transaction).await.map_err(apply_migration_error)?
        && (!ledger || !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version=202607220001)",
        ).fetch_one(&mut *transaction).await.map_err(apply_migration_error)?);
    if worker_first {
        sqlx::Executor::execute(&mut *transaction, STAGE_FILES)
            .await.map_err(apply_migration_error)?;
    }
    migrator.run_direct(&mut *transaction).await.map_err(|error| {
        let reason = error.to_string();
        if reason.contains("legacy archive requires repair") {
            TalosError::new(talos_error::ErrorCode::Conflict,
                "Back up the database and run the previous release's 0.1.8 history repair before upgrading.")
        } else if reason.contains("missing historical Session binding") {
            TalosError::new(talos_error::ErrorCode::Conflict,
                "Back up the database and restore missing Session bindings for orphaned events from a verified backup before upgrading.")
        } else {
            apply_migration_error(error)
        }
    })?;
    if worker_first {
        sqlx::Executor::execute(&mut *transaction, RESTORE_FILES)
            .await.map_err(apply_migration_error)?;
    }
    if migrator.iter().any(|m| m.version == cutover) {
        crate::handoff::resume(&mut transaction).await?;
        if !applied {
            retire_empty_tables(&mut transaction).await?;
        }
    }
        Ok(())
    }.await;
    if let Err(error) = result {
        // Drop queues rollback on SQLite's worker thread. Await it before another
        // pool connection can inspect the unchanged schema after a failed DDL.
        transaction
            .rollback()
            .await
            .map_err(apply_migration_error)?;
        return Err(error);
    }
    transaction.commit().await.map_err(apply_migration_error)
}

// SQLite DDL cannot conditionally drop a table based on its contents. Keep
// historical credentials and consent available to recovery tools if present.
async fn retire_empty_tables(db: &mut sqlx::SqliteConnection) -> TalosResult<()> {
    let empty_tables: Vec<String> = sqlx::query_scalar(
        "SELECT 'users' WHERE NOT EXISTS (SELECT 1 FROM users)
         UNION ALL SELECT 'user_tokens' WHERE NOT EXISTS (SELECT 1 FROM user_tokens)
         UNION ALL SELECT 'bindings' WHERE NOT EXISTS (SELECT 1 FROM bindings)
         UNION ALL SELECT 'sync_account_preferences' WHERE NOT EXISTS (SELECT 1 FROM sync_account_preferences)
         UNION ALL SELECT 'sync_bindings' WHERE NOT EXISTS (SELECT 1 FROM sync_bindings)
         UNION ALL SELECT 'sync_identity' WHERE NOT EXISTS (SELECT 1 FROM sync_identity)",
    )
    .fetch_all(&mut *db)
    .await
    .map_err(apply_migration_error)?;
    for table in empty_tables {
        sqlx::query(&format!("DROP TABLE {table}"))
            .execute(&mut *db)
            .await
            .map_err(apply_migration_error)?;
    }
    Ok(())
}

const STAGE_FILES: &str = "CREATE TEMP TABLE worker_files AS SELECT * FROM files;
            CREATE TEMP TABLE worker_tags AS SELECT * FROM file_tags;
            DROP TABLE file_tags; DROP TABLE files;";

const RESTORE_FILES: &str = "INSERT INTO files SELECT file_id,owner_user_id,project_id,
            storage_id,object_key,storage_peer_id,original_filename,mime_type,size_bytes,
            status,metadata_json,created_at,updated_at FROM worker_files;
            INSERT INTO file_tags SELECT * FROM worker_tags;
            DROP TABLE temp.worker_tags; DROP TABLE temp.worker_files;";

/// Upgrade a v1 Worker or a previously re-enabled local-only catalog in place.
pub async fn ensure_worker_file_catalog(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
) -> TalosResult<()> {
    let local_only: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='files')
         AND NOT EXISTS(SELECT 1 FROM pragma_table_info('files') WHERE name='storage_peer_id')",
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(apply_migration_error)?;
    if local_only {
        sqlx::query("ALTER TABLE files ADD COLUMN storage_peer_id TEXT")
            .execute(&mut **tx)
            .await
            .map_err(apply_migration_error)?;
        sqlx::Executor::execute(&mut **tx, STAGE_FILES)
            .await
            .map_err(apply_migration_error)?;
    }
    sqlx::Executor::execute(
        &mut **tx,
        include_str!("../../../../../conf/migrations/worker_files.sql"),
    )
    .await
    .map_err(apply_migration_error)?;
    if local_only {
        sqlx::Executor::execute(&mut **tx, RESTORE_FILES)
            .await
            .map_err(apply_migration_error)?;
    }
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
            OR EXISTS(SELECT 1 FROM sqlite_master WHERE name='execution_sessions')",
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

#[cfg(test)]
#[path = "error_migration_tests.rs"]
mod error_tests;

#[cfg(test)]
#[path = "event_generation_tests.rs"]
mod event_generation_tests;

#[cfg(test)]
#[path = "migration_worktree_tests.rs"]
mod worktree_tests;

#[cfg(test)]
#[path = "migration_execution_tests.rs"]
mod execution_tests;
