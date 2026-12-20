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
    crate::handoff::stage(&mut transaction, &migrator).await?;
    migrator
        .run_direct(&mut *transaction)
        .await
        .map_err(apply_migration_error)?;
    transaction.commit().await.map_err(apply_migration_error)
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
