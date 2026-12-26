use talos_config::TalosPaths;
use talos_error::TalosResult;
use talos_logging::LogGuard;
use tracing::info;

use super::TalosServerOptions;

/// Initializes logging and prepares resources needed for config loading.
pub async fn prepare_startup(options: Option<&TalosServerOptions>) -> TalosResult<LogGuard> {
    let paths = TalosPaths::resolve();
    // Embedded SDK clients can start without a LocalProduct lease.
    talos_upgrade::inspect_legacy_database_read_only(&paths).await?;
    let stdout = options
        .and_then(|options| options.logging_stdout)
        .unwrap_or(true);
    let startup: TalosResult<_> = (|| {
        let mut settings = talos_config::load_startup_logging(&paths)?;
        settings.logging.stdout = stdout;
        let guard = talos_logging::init_with_config(settings.logging, &settings.timezone)?;
        Ok((guard, settings.warning, settings.source_path))
    })();
    let (log_guard, warning, source_path) = startup.inspect_err(|error| {
        // No logging sink exists yet; stderr is the startup diagnostic boundary.
        eprintln!("startup logging failed: {error:#?}");
    })?;
    if let Some(warning) = warning {
        tracing::warn!("{warning}");
    }
    info!(config_file = %source_path.display(), log_file = %paths.log_file.display(), "startup logging initialized");
    let report =
        talos_upgrade::prepare_before_config_load().inspect_err(talos_logging::report_error)?;
    info!(report = ?report, "pre-config resource preparation completed");
    Ok(log_guard)
}
