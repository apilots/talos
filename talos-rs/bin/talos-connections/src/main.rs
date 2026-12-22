//! Standalone binary entrypoint for `talos-connections`.

use std::net::SocketAddr;
use std::sync::Arc;
use talos_auth::{AuthService, CloudAuthService};
use talos_config::Config;
use talos_connections::{run_migrations, ConnectionsConfig, ConnectionsServer, ConnectionsStore};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::SqliteStorage;
use tokio_util::sync::CancellationToken;
use tracing::info;

#[tokio::main]
async fn main() {
    let command = std::env::args().nth(1);
    if matches!(command.as_deref(), Some("--version" | "-V")) {
        println!("talos-connections {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if matches!(command.as_deref(), Some("--help" | "-h")) {
        print_help();
        return;
    }
    if let Some(arg) = command {
        eprintln!("unknown talos-connections argument: {arg}");
        print_help();
        std::process::exit(2);
    }

    if let Err(error) = run().await {
        talos_logging::report_error(&error);
        eprintln!("talos-connections error: {}", error.to_api_error().message);
        std::process::exit(1);
    }
}

async fn run() -> TalosResult<()> {
    let config = Config::load()?;
    let _log_guard = talos_logging::init_with_config(config.logging.clone(), &config.timezone)?;

    let db_path = config.talos_paths().data_dir.join("connections.db");
    let db_str = db_path
        .to_str()
        .ok_or_else(|| TalosError::internal("Connections database path is not valid UTF-8."))?;
    let storage = SqliteStorage::new(db_str).await?;
    run_migrations(storage.pool()).await?;

    let store = ConnectionsStore::new(storage.pool().clone());
    let auth: Arc<dyn AuthService> =
        Arc::new(CloudAuthService::new(config.cloud.api_base_url.clone()));
    let callback_origin = (!config.cloud.agent_base_url.trim().is_empty())
        .then(|| config.cloud.agent_base_url.clone());
    let server = ConnectionsServer::new(
        store,
        auth,
        ConnectionsConfig {
            preview_base_url: config.storage.files.preview_base_url.clone(),
            callback_origin,
            auth_disabled: !config.gateway.auth,
        },
    );

    let addr = resolve_listen_addr(&config.gateway.host, config.gateway.port).await?;
    let shutdown = CancellationToken::new();
    let signal_shutdown = shutdown.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        signal_shutdown.cancel();
    });

    info!(address = %addr, "Starting talos-connections");
    server.serve(addr, shutdown).await
}

async fn resolve_listen_addr(host: &str, port: u16) -> TalosResult<SocketAddr> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let mut addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|error| {
            TalosError::from_source(
                ErrorCode::InvalidRequest,
                "Failed to resolve listen host.",
                error,
            )
        })?;
    addrs.next().ok_or_else(|| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            "Configured listen host resolved to no addresses.",
        )
    })
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn print_help() {
    println!(
        "Talos Connections {}\n\nUsage:\n  talos-connections\n  talos-connections --version\n  talos-connections --help",
        env!("CARGO_PKG_VERSION")
    );
}
