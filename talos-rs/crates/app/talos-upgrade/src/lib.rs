use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use sqlx::SqlitePool;
use talos_config::{Config, DatabaseType};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::SqliteStorage;

mod clients;
mod guard;
mod preparation;
mod state;

pub use clients::{ClientAccess, LocalProduct};
pub use guard::{
    inspect_legacy_database_read_only, inspect_product_home_read_only, prepare_execution_database,
};
pub use preparation::{BeforeConfigLoadReport, RuntimeResourcesReport};
pub use state::UpgradeRunReport;

/// Result of the database-owned SQL migration phase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseMigrationReport {
    pub applied_versions: Vec<i64>,
    pub total_applied_count: usize,
}

/// Inputs for the serial startup boundary executed before runtime assembly.
pub struct StartupUpgradeParams<'a> {
    pub product: LocalProduct,
    pub config: &'a Config,
    pub storage: &'a Arc<SqliteStorage>,
    pub database_migration_dir: &'a Path,
}

/// Complete result of all startup migrations and product initialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupUpgradeReport {
    pub database: DatabaseMigrationReport,
    pub product: UpgradeRunReport,
    pub workspace_prefix: PathBuf,
}

/// Run all startup migrations serially before any Service or Agent is built.
pub async fn run_startup_upgrades(
    params: StartupUpgradeParams<'_>,
) -> TalosResult<StartupUpgradeReport> {
    run_startup_upgrades_for_version(params, env!("CARGO_PKG_VERSION")).await
}

async fn run_startup_upgrades_for_version(
    params: StartupUpgradeParams<'_>,
    current_version: &str,
) -> TalosResult<StartupUpgradeReport> {
    let started_at = Instant::now();
    if params.config.storage.database_type != DatabaseType::Sqlite {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            format!(
                "unsupported storage.database_type: {}",
                params.config.storage.database_type
            ),
        ));
    }

    let paths = params.config.talos_paths();
    guard::reject_legacy_execution_file(&paths.data_dir.join("worker/execution.sqlite"))?;
    guard::guard_pool_against_legacy(params.storage.pool()).await?;

    tracing::info!(
        migration_dir = %params.database_migration_dir.display(),
        "startup upgrade sequence started"
    );
    let database_started_at = Instant::now();
    let before = applied_versions(params.storage.pool()).await?;
    talos_store::migration::run_migrations(params.storage.pool(), params.database_migration_dir)
        .await
        .map_err(|error| {
            tracing::error!(
                migration_dir = %params.database_migration_dir.display(),
                elapsed_ms = database_started_at.elapsed().as_millis(),
                error = %error,
                "database migration phase failed"
            );
            error
        })?;
    let after = applied_versions(params.storage.pool()).await?;
    let applied_versions: Vec<i64> = after
        .iter()
        .copied()
        .filter(|version| !before.contains(version))
        .collect();
    let database = DatabaseMigrationReport {
        applied_versions,
        total_applied_count: after.len(),
    };
    tracing::info!(
        report = ?database,
        elapsed_ms = database_started_at.elapsed().as_millis(),
        "database migration phase completed"
    );

    let product =
        state::record_product_startup(&paths.talos_home, params.product, current_version)?;
    let workspace_prefix = initialize_workspace_prefix(params.config)?;
    let report = StartupUpgradeReport {
        database,
        product,
        workspace_prefix,
    };
    tracing::info!(
        report = ?report,
        elapsed_ms = started_at.elapsed().as_millis(),
        "startup upgrade sequence completed"
    );
    Ok(report)
}

/// Prepare product-managed resources needed before strict config loading.
pub fn prepare_before_config_load() -> TalosResult<BeforeConfigLoadReport> {
    preparation::prepare_before_config_load()
}

/// Prepare database migration resources after strict config loading.
pub fn prepare_runtime_resources(config: &Config) -> TalosResult<RuntimeResourcesReport> {
    preparation::prepare_runtime_resources(config)
}

fn initialize_workspace_prefix(config: &Config) -> TalosResult<PathBuf> {
    let prefix = config.workspace_root_prefix(config.default_workspace_id())?;
    fs::create_dir_all(&prefix)
        .map_err(|error| io_error("create current workspace prefix", &prefix, error))?;
    let anonymous = prefix.join("anonymous");
    fs::create_dir_all(&anonymous)
        .map_err(|error| io_error("create anonymous workspace", &anonymous, error))?;
    tracing::info!(
        workspace_prefix = %prefix.display(),
        "workspace layout initialized"
    );
    Ok(prefix)
}

async fn applied_versions(pool: &SqlitePool) -> TalosResult<Vec<i64>> {
    let ledger_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations')",
    )
    .fetch_one(pool)
    .await
    .map_err(|error| {
        TalosError::internal_with_source(
            "inspect SQLx migration ledger; technical details were withheld.",
            error,
        )
    })?;
    if !ledger_exists {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT version FROM _sqlx_migrations WHERE success = TRUE ORDER BY version ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| {
        TalosError::internal_with_source(
            "read SQLx migration ledger; technical details were withheld.",
            error,
        )
    })
}

fn io_error(operation: &str, path: &Path, error: std::io::Error) -> TalosError {
    let diagnostic = format!("{operation} {}: {error}", path.display());
    TalosError::internal_with_source(
        "Upgrade filesystem operation failed; technical details were withheld.",
        error,
    )
    .context(diagnostic)
}

#[cfg(test)]
#[path = "startup_tests.rs"]
mod tests;
