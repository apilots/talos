//! Standalone binary entrypoint for `talos-connections`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use talos_auth::{AuthService, CloudAuthService, CloudLoginService, UserService};
use talos_config::{connections_service::ServiceConfig, TalosPaths};
use talos_connections::{
    inspect_database_read_only, run_migrations, ConnectionsConfig, ConnectionsServer,
    ConnectionsStore,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::SqliteStorage;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

const TALOS_WEBUI_DIR_ENV: &str = "TALOS_WEBUI_DIR";
#[tokio::main]
async fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-V") => println!("talos-connections {}", env!("CARGO_PKG_VERSION")),
        Some("--help" | "-h") => println!("Usage: talos-connections [--version | --help]\nConfig: TALOS_CONNECTIONS_CONFIG or $TALOS_HOME/conf/talos-connections.yaml"),
        Some(arg) => {
            eprintln!("Unknown talos-connections argument: {arg}");
            std::process::exit(2);
        }
        None => if let Err(error) = run().await {
            talos_logging::report_error(&error);
            eprintln!("talos-connections error: {}", error.to_api_error().message);
            std::process::exit(1);
        }
    }
}

async fn run() -> TalosResult<()> {
    let talos_paths = TalosPaths::resolve();
    let config = ServiceConfig::load(&talos_paths)?;
    let _log_guard = talos_logging::init_with_config(config.logging, &config.timezone)?;
    let db_path = talos_paths.data_dir.join("talos-connections.db");
    inspect_database_read_only(&db_path).await?;
    let db_str = db_path
        .to_str()
        .ok_or_else(|| TalosError::internal("Connections database path is not valid UTF-8."))?;
    let storage = SqliteStorage::new(db_str).await?;
    run_migrations(storage.pool()).await?;

    let store = ConnectionsStore::new(storage.pool().clone());
    let cloud_auth = Arc::new(
        CloudAuthService::new(config.cloud.api_base_url.clone())
            .with_introspection_ttl(config.cloud.auth.introspection_cache_ttl_seconds),
    );
    let auth: Arc<dyn AuthService> = cloud_auth.clone();
    let user_service: Arc<dyn UserService> = cloud_auth;
    let cloud_login = Arc::new(CloudLoginService::without_local_cache(
        config.cloud.api_base_url,
    ));
    let webui_dir = resolve_webui_dir();
    let connections = config.connections;
    let server = ConnectionsServer::new(
        store,
        auth,
        ConnectionsConfig {
            preview_base_url: connections.preview_base_url,
            callback_origin: Some(connections.base_url.clone()),
            public_origin: Some(connections.base_url),
            trust_forwarded_proto: connections.trust_forwarded_proto,
            listener_tls: false,
            cloud_auth_url: Some(config.cloud.web_base_url),
            allowed_origins: connections.allowed_origins,
            ..Default::default()
        },
    )
    .with_user_service(user_service)
    .with_cloud_login(cloud_login)
    .with_webui_dir(webui_dir);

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

fn resolve_webui_dir() -> Option<PathBuf> {
    if let Some(env_dir) = std::env::var_os(TALOS_WEBUI_DIR_ENV).map(PathBuf::from) {
        if is_webui_dir(&env_dir) {
            let resolved = canonical_or_original(env_dir);
            info!("Serving Talos WebUI from {}", resolved.display());
            return Some(resolved);
        }
        warn!(
            "{} is set but {} was not found; starting API-only connections server.",
            TALOS_WEBUI_DIR_ENV,
            env_dir.join("index.html").display()
        );
        return None;
    }

    let mut candidates = Vec::new();
    if let Some(resources) = std::env::var_os("TALOS_RESOURCE_DIR") {
        candidates.push(PathBuf::from(resources).join("webui"));
    }
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            candidates.push(exe_dir.join("webui"));
            candidates.push(exe_dir.join("..").join("webui"));
        }
    }
    if let Ok(current_dir) = std::env::current_dir() {
        candidates.push(current_dir.join("webui"));
    }

    for candidate in candidates {
        if is_webui_dir(&candidate) {
            let resolved = canonical_or_original(candidate);
            info!("Serving Talos WebUI from {}", resolved.display());
            return Some(resolved);
        }
    }

    None
}

fn is_webui_dir(path: &Path) -> bool {
    path.join("index.html").is_file()
}

fn canonical_or_original(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}
