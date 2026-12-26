//! Standalone binary entrypoint for `talos-connections`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use talos_auth::{
    AuthService, CloudAuthService, CloudLoginService, CloudSessionCacheManager, UserService,
};
use talos_config::Config;
use talos_connections::{
    inspect_database_read_only, run_migrations, ConnectionsConfig, ConnectionsServer,
    ConnectionsStore,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::SqliteStorage;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

const TALOS_WEBUI_DIR_ENV: &str = "TALOS_WEBUI_DIR";
const TALOS_CONNECTIONS_ALLOWED_ORIGINS_ENV: &str = "TALOS_CONNECTIONS_ALLOWED_ORIGINS";
const TALOS_CONNECTIONS_PUBLIC_ORIGIN_ENV: &str = "TALOS_CONNECTIONS_PUBLIC_ORIGIN";
const TALOS_CONNECTIONS_TRUST_FORWARDED_PROTO_ENV: &str = "TALOS_CONNECTIONS_TRUST_FORWARDED_PROTO";

struct CliOptions {
    allowed_origins: Vec<String>,
    public_origin: Option<String>,
    trust_forwarded_proto: bool,
}

#[tokio::main]
async fn main() {
    let cli = match parse_cli_args() {
        Ok(Some(opts)) => opts,
        Ok(None) => return,
        Err(message) => {
            eprintln!("{message}");
            print_help();
            std::process::exit(2);
        }
    };

    if let Err(error) = run(cli).await {
        talos_logging::report_error(&error);
        eprintln!("talos-connections error: {}", error.to_api_error().message);
        std::process::exit(1);
    }
}

fn parse_cli_args() -> Result<Option<CliOptions>, String> {
    let mut allowed_origins = Vec::new();
    let mut public_origin = None;
    let mut trust_forwarded_proto = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" | "-V" => {
                println!("talos-connections {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--help" | "-h" => {
                print_help();
                return Ok(None);
            }
            "--allowed-origin" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --allowed-origin".to_string())?;
                allowed_origins.push(value);
            }
            _ if arg.starts_with("--allowed-origin=") => {
                let value = arg.trim_start_matches("--allowed-origin=");
                if value.is_empty() {
                    return Err("missing value for --allowed-origin".to_string());
                }
                allowed_origins.push(value.to_string());
            }
            "--public-origin" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --public-origin".to_string())?;
                public_origin = Some(value);
            }
            _ if arg.starts_with("--public-origin=") => {
                let value = arg.trim_start_matches("--public-origin=");
                if value.is_empty() {
                    return Err("missing value for --public-origin".to_string());
                }
                public_origin = Some(value.to_string());
            }
            "--trust-forwarded-proto" => {
                trust_forwarded_proto = true;
            }
            _ => return Err(format!("unknown talos-connections argument: {arg}")),
        }
    }
    Ok(Some(CliOptions {
        allowed_origins,
        public_origin,
        trust_forwarded_proto,
    }))
}

fn resolve_public_origin(cli_origin: Option<String>) -> Option<String> {
    cli_origin
        .or_else(|| std::env::var(TALOS_CONNECTIONS_PUBLIC_ORIGIN_ENV).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn resolve_trust_forwarded_proto(cli_flag: bool) -> bool {
    cli_flag
        || std::env::var(TALOS_CONNECTIONS_TRUST_FORWARDED_PROTO_ENV)
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn resolve_allowed_origins(cli_origins: Vec<String>) -> Vec<String> {
    let mut origins = Vec::new();
    if let Ok(env_val) = std::env::var(TALOS_CONNECTIONS_ALLOWED_ORIGINS_ENV) {
        for part in env_val.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                origins.push(trimmed.to_string());
            }
        }
    }
    for origin in cli_origins {
        let trimmed = origin.trim();
        if !trimmed.is_empty() {
            origins.push(trimmed.to_string());
        }
    }
    origins
}

async fn run(cli: CliOptions) -> TalosResult<()> {
    if std::env::var_os("TALOS_CONFIG").is_none() {
        talos_config::refresh_default_config_template()?;
        talos_config::upgrade_default_config()?;
    }
    let config = Config::load()?;
    if !config.gateway.auth {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "talos-connections requires gateway.auth = true.",
        ));
    }
    let _log_guard = talos_logging::init_with_config(config.logging.clone(), &config.timezone)?;

    let talos_paths = config.talos_paths();
    let db_path = talos_paths.data_dir.join("connections.db");
    inspect_database_read_only(&db_path).await?;
    let db_str = db_path
        .to_str()
        .ok_or_else(|| TalosError::internal("Connections database path is not valid UTF-8."))?;
    let storage = SqliteStorage::new(db_str).await?;
    run_migrations(storage.pool()).await?;

    let store = ConnectionsStore::new(storage.pool().clone());
    let cloud_auth = Arc::new(CloudAuthService::new(config.cloud.api_base_url.clone()));
    let auth: Arc<dyn AuthService> = cloud_auth.clone();
    let user_service: Arc<dyn UserService> = cloud_auth;
    let cloud_login = Arc::new(CloudLoginService::new(
        config.cloud.api_base_url.clone(),
        CloudSessionCacheManager::for_talos_home(talos_paths.talos_home.clone()),
    ));
    let callback_origin = (!config.cloud.agent_base_url.trim().is_empty())
        .then(|| config.cloud.agent_base_url.clone());
    let cloud_auth_url =
        (!config.cloud.web_base_url.trim().is_empty()).then(|| config.cloud.web_base_url.clone());
    let webui_dir = resolve_webui_dir();
    let allowed_origins = resolve_allowed_origins(cli.allowed_origins);
    let public_origin = resolve_public_origin(cli.public_origin);
    let trust_forwarded_proto = resolve_trust_forwarded_proto(cli.trust_forwarded_proto);
    let server = ConnectionsServer::new(
        store,
        auth,
        ConnectionsConfig {
            preview_base_url: config.storage.files.preview_base_url.clone(),
            callback_origin,
            public_origin,
            trust_forwarded_proto,
            listener_tls: false,
            cloud_auth_url,
            allowed_origins,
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

fn print_help() {
    println!(
        "Talos Connections {}\n\nUsage:\n  talos-connections [--allowed-origin <ORIGIN>] [--public-origin <ORIGIN>] [--trust-forwarded-proto]\n  talos-connections --version\n  talos-connections --help\n\nEnv:\n  TALOS_CONNECTIONS_ALLOWED_ORIGINS        Comma-separated cross-origin browser origins\n  TALOS_CONNECTIONS_PUBLIC_ORIGIN          Public browser origin (scheme + host + port)\n  TALOS_CONNECTIONS_TRUST_FORWARDED_PROTO  Trust X-Forwarded-Proto from reverse proxy (true/1)",
        env!("CARGO_PKG_VERSION")
    );
}
