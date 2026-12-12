//! Partial startup settings share Config's environment resolution before logging exists.
use crate::{default_timezone, env::RuntimeEnv, loader, TalosPaths};
use talos_error::TalosResult;
use talos_logging::LoggingConfig;

/// Resolved early settings and their source, without creating a logging owner.
pub struct StartupLoggingConfig {
    pub logging: LoggingConfig,
    pub timezone: String,
    pub warning: Option<String>,
    pub source_path: std::path::PathBuf,
}

/// Read only startup logging settings before upgrades and strict config loading.
/// Root timezone and logging strings use the same dotenv/process environment
/// resolver as the full Config loader. This function never initializes a sink,
/// mutates the environment, runs upgrades or contacts remote services.
/// Missing or malformed YAML retains startup defaults and a deferred warning;
/// full configuration validation remains the normal loader's responsibility.
pub fn load_startup_logging(paths: &TalosPaths) -> TalosResult<StartupLoggingConfig> {
    let source_path =
        loader::explicit_config_path(None).unwrap_or_else(|| paths.config_file.clone());
    let runtime_env = RuntimeEnv::load(&paths.env_file)?;
    let (mut logging, timezone, warning) =
        startup_logging_config(paths, &source_path, &runtime_env);
    apply_logging_environment(&mut logging, &runtime_env);
    Ok(StartupLoggingConfig {
        logging,
        timezone,
        warning,
        source_path,
    })
}

pub(crate) fn apply_logging_environment(logging: &mut LoggingConfig, env: &RuntimeEnv) {
    if let Some(format) = env.get("TALOS_LOG_FORMAT") {
        logging.format = format.into();
    }
}

fn startup_logging_config(
    paths: &TalosPaths,
    config_file: &std::path::Path,
    runtime_env: &RuntimeEnv,
) -> (LoggingConfig, String, Option<String>) {
    let config = LoggingConfig {
        file: Some(paths.log_file.to_string_lossy().to_string()),
        ..LoggingConfig::default()
    };
    let raw = match std::fs::read_to_string(config_file) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (config, default_timezone(), None);
        }
        Err(error) => {
            return (
                config,
                default_timezone(),
                Some(format!(
                    "failed to read logging config {}: {error}",
                    config_file.display()
                )),
            )
        }
    };
    let mut root = match serde_yaml::from_str::<serde_yaml::Value>(&raw) {
        Ok(root) => root,
        Err(error) => {
            return (
                config,
                default_timezone(),
                Some(format!(
                    "failed to parse logging config yaml {}: {error}",
                    config_file.display()
                )),
            )
        }
    };
    if let Err(error) = crate::upgrade::relocate_legacy_config(&mut root) {
        return (
            config,
            default_timezone(),
            Some(error.diagnostic_message().to_owned()),
        );
    }
    let mut root = match serde_json::to_value(root) {
        Ok(root) => root,
        Err(error) => {
            return (
                config,
                default_timezone(),
                Some(format!("convert startup logging config: {error}")),
            )
        }
    };
    loader::resolve_value_placeholders(&mut root, runtime_env);
    let timezone = root
        .get("common")
        .and_then(|common| common.get("timezone"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(default_timezone);
    let Some(logging) = root.get("logging") else {
        return (config, timezone, None);
    };
    match serde_json::from_value::<LoggingConfig>(logging.clone()) {
        Ok(mut parsed) => {
            if parsed.file.is_none() {
                parsed.file = config.file;
            }
            (parsed, timezone, None)
        }
        Err(error) => (
            config,
            timezone,
            Some(format!(
                "failed to decode logging config {}: {error}",
                config_file.display()
            )),
        ),
    }
}

#[cfg(test)]
#[path = "startup_logging_tests.rs"]
mod tests;
