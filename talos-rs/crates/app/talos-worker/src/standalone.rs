use std::path::Path;

use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};

use talos_types::NodeType;

#[path = "standalone_enrollment.rs"]
mod enrollment;

pub async fn run() -> TalosResult<()> {
    start(NodeType::Managed).await
}

/// A native personal Worker always declares Personal on registration and reconnect.
pub async fn run_personal() -> TalosResult<()> {
    start(NodeType::Personal).await
}

/// Return false only when a fresh installation needs a one-time code.
pub async fn setup_personal(code: &str) -> TalosResult<bool> {
    talos_upgrade::prepare_before_config_load()?;
    let mut config = Config::load()?;
    validate_standalone(&config)?;
    enrollment::setup(&mut config, code).await
}

async fn start(node_type: NodeType) -> TalosResult<()> {
    talos_upgrade::prepare_before_config_load().inspect_err(talos_logging::report_error)?;
    let config = Config::load().inspect_err(talos_logging::report_error)?;
    let _log_guard = init_logging(&config).inspect_err(talos_logging::report_error)?;
    run_with_config(config, node_type)
        .await
        .inspect_err(talos_logging::report_error)
}

fn validate_standalone(config: &Config) -> TalosResult<()> {
    if config.agent_node.control_plane.is_some() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Standalone Workers do not serve a control-plane listener",
        ));
    }
    config.agent_node.validate(&config.gateway)
}

async fn run_with_config(config: Config, node_type: NodeType) -> TalosResult<()> {
    validate_standalone(&config)?;
    config.agent_node.runner.as_ref().ok_or_else(|| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            "agent_node.runner is required for talos-worker",
        )
    })?;
    let mut worker = crate::RegisteredWorker::start_for_host(config, node_type, None).await?;
    let result =
        tokio::select! { _ = shutdown_signal() => Ok(()), result = worker.wait() => result };
    let cleanup = worker.shutdown().await;
    result.and(cleanup)
}

fn init_logging(config: &Config) -> TalosResult<talos_logging::LogGuard> {
    talos_logging::init_with_config(config.logging.clone(), &config.timezone)
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};

        let mut terminate = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

pub(crate) fn read_credential(path: &Path, conf_dir: &Path) -> TalosResult<String> {
    if !path.is_absolute() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Agent node credential file must be an absolute path",
        ));
    }
    let metadata = std::fs::symlink_metadata(path).map_err(|error| {
        TalosError::internal_with_source(
            "Read Agent node credential metadata; technical details were withheld.",
            error,
        )
    })?;
    if !metadata.file_type().is_file() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Agent node credential must be a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o777 != 0o600 {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Agent node credential file must have mode 0600",
            ));
        }
    }
    let actual = path.canonicalize().map_err(|error| {
        TalosError::internal_with_source(
            "Resolve Agent node credential file; technical details were withheld.",
            error,
        )
    })?;
    let config_root = conf_dir.canonicalize().map_err(|error| {
        TalosError::internal_with_source(
            "Resolve Agent node configuration directory; technical details were withheld.",
            error,
        )
    })?;
    if !actual.starts_with(config_root) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Agent node credential file must be inside the configuration directory",
        ));
    }
    let token = std::fs::read_to_string(path).map_err(|error| {
        TalosError::internal_with_source(
            "Read Agent node credential; technical details were withheld.",
            error,
        )
    })?;
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Agent node credential file is empty",
        ));
    }
    Ok(token)
}

#[cfg(test)]
#[path = "standalone_tests.rs"]
mod tests;
