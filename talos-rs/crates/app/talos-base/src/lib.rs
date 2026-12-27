#[cfg(feature = "server")]
mod server_routing;
#[cfg(feature = "server")]
mod server_runtime;
#[cfg(feature = "server")]
pub use server_runtime::{run_server, TalosServerHandle, TalosServerRuntime};
mod webui;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use webui::canonical_or_original;
#[cfg(test)]
use webui::{resolve_webui_dir, WebuiLookupInput, WebuiLookupResult};

use talos_app_server::BackgroundTaskDrain;
use talos_auth::AuthService;
use talos_automation::Automation;
use talos_config::Config;
use talos_error::{TalosError, TalosResult};
use talos_gateway::Gateway;
use talos_logging::LogGuard;
use talos_service::TalosService;

pub use talos_upgrade::{ClientAccess, LocalProduct};
use tracing::info;

#[cfg(feature = "server")]
const TALOS_WEBUI_DIR_ENV: &str = "TALOS_WEBUI_DIR";

#[cfg(test)]
mod agent_resource_tests;
mod application_account_refresh;
mod application_automation;
mod application_computer_directory;
mod application_computer_identity;
mod application_computer_retirement;
mod application_desktop;
mod application_host;
mod application_native_jobs;
mod application_runtime;
mod application_storage;
pub mod assembly;
mod browser_host;
mod computer_management;
mod configured_provider;
pub mod connections_client;
#[cfg(all(test, feature = "relay-client"))]
mod connections_e2e_tests;
pub mod connections_session;
mod desktop_application;
mod desktop_cloud;
mod desktop_enrollment;
mod desktop_media;
mod desktop_relay;
#[cfg(all(test, feature = "relay-client"))]
mod desktop_relay_fixture;
#[cfg(test)]
mod dream_memory_maintenance_tests;
mod host_identity;
mod llm_provider;
mod local_gateway;
const SESSION_ARTIFACTS: bool = true;
mod management_host;
mod native_job_controls;
#[cfg(feature = "relay-client")]
pub mod relay_host;
mod startup;
#[cfg(all(target_os = "macos", feature = "acp-pi"))]
pub mod swarm_pi;

#[cfg(test)]
pub(crate) use application_runtime::build_application_runtime_with_migration_dir;

/// Local owner diagnostics and runtime role policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionOwnershipPolicy {
    pub kind: talos_error::SessionOwnerKind,
}

impl Default for SessionOwnershipPolicy {
    fn default() -> Self {
        Self {
            kind: talos_error::SessionOwnerKind::Server,
        }
    }
}

/// Whether the host publishes its local Computer to the control plane.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ComputerRegistration {
    #[default]
    Enabled,
    LocalOnly,
}

#[derive(Debug, Clone, Default)]
pub struct TalosServerOptions {
    pub computer_registration: ComputerRegistration,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub logging_stdout: Option<bool>,
    pub auth_disabled: Option<bool>,
    pub webui_dir: Option<PathBuf>,
    pub session_ownership: Option<SessionOwnershipPolicy>,
}

/// Owns the resources created for an in-process app-server runtime.
///
/// This is the product-level embedded entrypoint result used by local clients such as the TUI.
/// Callers must keep the `log_guard` alive for the lifetime of the embedded runtime.
pub struct EmbeddedAppServer {
    pub log_guard: LogGuard,
    pub runtime: TalosApplicationRuntime,
}

/// Product-definition ports for short management commands. No execution runtime is owned.
pub struct TalosProductRuntime {
    pub config: Config,
    pub service: Arc<TalosService>,
    pub auth_service: Arc<dyn AuthService>,
    pub gateway: Arc<Gateway>,
}
pub struct EmbeddedProductServer {
    pub log_guard: LogGuard,
    pub runtime: TalosProductRuntime,
}

#[derive(Clone)]
pub struct TalosApplicationRuntime {
    pub(crate) host: Arc<application_host::ApplicationHost>,
    pub(crate) host_id: String,
    pub(crate) execution: Option<assembly::ExecutionRuntime>,
    pub(crate) execution_host: Option<Arc<assembly::ExecutionHost>>,
    pub(crate) resource_stop: tokio_util::sync::CancellationToken,
    _resource_stop_guard: Arc<tokio_util::sync::DropGuard>,
    pub(crate) connections_session:
        Arc<tokio::sync::Mutex<Option<crate::connections_session::ConnectionsSession>>>,
    pub(crate) registration_failures: tokio::sync::watch::Sender<Option<talos_error::ApiError>>,
    pub config: Config,
    pub service: Arc<TalosService>,
    pub auth_service: Arc<dyn AuthService>,
    pub gateway: Arc<Gateway>,
    #[cfg(test)]
    #[cfg_attr(
        not(any(feature = "server", feature = "relay-client")),
        expect(dead_code)
    )]
    pub(crate) session_store: Arc<dyn talos_store::session::SessionStore>,
    automation: Automation,
    _native_job_host: Arc<dyn talos_service::NativeJobHost>,
}

impl TalosApplicationRuntime {
    /// Stable management identity for authenticated Connect and Relay.
    pub fn host_id(&self) -> &str {
        &self.host_id
    }
}

pub async fn run_app_server(product: LocalProduct) -> TalosResult<()> {
    let logging_options = TalosServerOptions {
        logging_stdout: Some(false),
        ..TalosServerOptions::default()
    };
    let _log_guard = startup::prepare_startup(Some(&logging_options)).await?;
    async {
        let config = load_runtime_config()?;
        let config_source = resolve_config_source_path(&config);
        log_config_source(config_source);
        run_json_rpc_stdio_after_startup(config, product).await
    }
    .await
    .inspect_err(talos_logging::report_error)
}

/// Starts the product-managed in-process app-server runtime.
///
/// This entrypoint owns the full startup lifecycle for embedded clients: startup logging,
/// resource preparation, config loading, serial upgrades, and runtime assembly.
/// Lower-level runtime builders must not repeat startup lifecycle work.
///
/// The bundled Browser MCP re-enters the current executable with `--browser-mcp`.
/// Embedding hosts must handle that argument before normal CLI parsing or startup
/// by awaiting [`run_browser_mcp`] and then returning. Keep stdout reserved for
/// MCP in that branch; it requires neither authentication nor model configuration.
pub async fn run_embedded_app_server(
    options: Option<&TalosServerOptions>,
) -> TalosResult<EmbeddedAppServer> {
    let log_guard = startup::prepare_startup(options).await?;
    let runtime = async {
        let config = load_runtime_config()?;
        let config_source = resolve_config_source_path(&config);
        log_config_source(config_source);
        build_application_runtime_after_startup(
            config,
            None,
            options,
            if options.is_some_and(|o| o.computer_registration == ComputerRegistration::LocalOnly) {
                LocalProduct::Tui
            } else {
                LocalProduct::AppServer
            },
        )
        .await
    }
    .await
    .inspect_err(talos_logging::report_error)?;
    Ok(EmbeddedAppServer { log_guard, runtime })
}

/// Open existing product definitions without starting execution, Sync, registration or schedulers.
pub async fn run_embedded_product_server(
    options: Option<&TalosServerOptions>,
    manage_execution: bool,
) -> TalosResult<EmbeddedProductServer> {
    let log_guard = startup::prepare_startup(options).await?;
    let config = load_runtime_config()?;
    let runtime =
        application_runtime::build_product_runtime(config, None, manage_execution).await?;
    Ok(EmbeddedProductServer { log_guard, runtime })
}

pub fn should_print_version(arg: Option<&str>) -> bool {
    matches!(arg, Some("--version" | "-V" | "version"))
}

pub fn should_print_help(arg: Option<&str>) -> bool {
    matches!(arg, Some("--help" | "-h" | "help"))
}

fn load_runtime_config() -> TalosResult<Config> {
    let config = Config::load()?;
    config.validate_runtime()?;
    Ok(config)
}

fn resolve_config_source_path(config: &Config) -> Option<PathBuf> {
    let config_path = config.source_path();
    config_path
        .exists()
        .then(|| canonical_or_original(config_path))
}

fn log_config_source(config_source: Option<PathBuf>) {
    if let Some(path) = config_source {
        info!("Config loaded from {}", path.display());
    }
}

pub fn exit_with_error(context: &str, error: TalosError) -> ! {
    eprintln!("{context}: {}", error.to_api_error().message);
    std::process::exit(1);
}

/// Stops local execution and drains product delivery before subscriptions close.
/// The runtime alone owns final execution and Provider teardown.
struct ProductDeliveryDrain {
    host: Arc<application_host::ApplicationHost>,
    execution_host: Arc<assembly::ExecutionHost>,
    automation: Automation,
}

impl ProductDeliveryDrain {
    fn new(runtime: &TalosApplicationRuntime) -> TalosResult<Self> {
        Ok(Self {
            host: runtime.host.clone(),
            execution_host: runtime
                .execution_host
                .clone()
                .ok_or_else(|| TalosError::internal("Stdio requires an execution host."))?,
            automation: runtime.automation.clone(),
        })
    }
}

#[async_trait::async_trait]
impl BackgroundTaskDrain for ProductDeliveryDrain {
    async fn drain(&self, timeout: Duration) -> TalosResult<()> {
        application_automation::drain_runtime(
            &self.host,
            Some(&self.execution_host),
            &self.automation,
            &self.host.service,
            timeout,
        )
        .await
    }
}

pub fn init_logging(
    config: &Config,
    options: Option<&TalosServerOptions>,
) -> TalosResult<LogGuard> {
    let config = apply_runtime_options(config.clone(), options);
    talos_logging::init_with_config(config.logging, &config.timezone)
}

async fn run_json_rpc_stdio_after_startup(
    config: Config,
    product: LocalProduct,
) -> TalosResult<()> {
    let max_incoming_frame_bytes = usize::try_from(
        config
            .storage
            .files
            .limits
            .max_upload_bytes
            .div_ceil(3)
            .saturating_mul(4)
            .saturating_add(1024 * 1024),
    )
    .unwrap_or(usize::MAX);
    let desktop_host_name = std::env::var("TALOS_DESKTOP_HOSTNAME").ok();
    // Desktop enrollment verifies the current saved login before attaching a
    // cloud identity. A saved node credential alone must not bypass that check.
    let mut runtime_config = config.clone();
    if desktop_host_name.is_some() {
        runtime_config.connections.registration = None;
    }
    let runtime = build_application_runtime_after_startup(
        runtime_config,
        None,
        desktop_host_name
            .as_ref()
            .map(|_| desktop_session_options())
            .as_ref(),
        product,
    )
    .await?;
    let result = serve_stdio(
        &runtime,
        &config,
        desktop_host_name,
        max_incoming_frame_bytes,
    )
    .await;
    let result = application_automation::combine(result, runtime.shutdown().await);
    runtime.auth_service.shutdown().await;
    result
}

async fn serve_stdio(
    runtime: &TalosApplicationRuntime,
    config: &Config,
    desktop_host_name: Option<String>,
    max_incoming_frame_bytes: usize,
) -> TalosResult<()> {
    let desktop_host_bridge = if desktop_host_name.is_some() {
        let bridge = talos_app_server::DesktopHostBridge::new();
        runtime
            .execution
            .as_ref()
            .expect("Computer composition owns its embedded execution runtime")
            .browser()
            .set_backend(talos_browser::NativeBrowser::new(bridge.clone()))?;
        Some(bridge)
    } else {
        None
    };
    let replay_limit = config.agent.timeline_replay_batch_size.max(1);
    let app = Arc::new(
        talos_app_server::TalosApplicationAdapter::new(runtime.gateway.clone(), replay_limit)
            .with_drain_provider(Box::new(ProductDeliveryDrain::new(runtime)?))
            .with_cloud_api_base_url(config.cloud.api_base_url.clone()),
    );
    let validator = Arc::new(talos_app_server::AuthServiceCredentialValidator::new(
        runtime.auth_service.clone(),
        runtime.gateway.clone(),
    ));
    let app: Arc<dyn talos_app_server::AppServerApplication> = match desktop_host_name {
        Some(device_name) => Arc::new(desktop_application::DesktopApplication::new(
            runtime,
            device_name,
            app,
            desktop_host_bridge
                .clone()
                .expect("Desktop host bridge is composed together"),
        )),
        None => Arc::new(desktop_application::DesktopApplication::new(
            runtime,
            config.agent.name.clone(),
            app,
            talos_app_server::DesktopHostBridge::new(),
        )),
    };
    talos_app_server::run_stdio_with_max_frame_bytes(
        app,
        validator,
        talos_app_server::AppServerConfig {
            desktop_host: desktop_host_bridge,
            capabilities: talos_app_protocol::requests::ServerCapabilities {
                relay: false,
                session_artifacts: SESSION_ARTIFACTS,
                swarm: true,
            },
            auth_enabled: config.gateway.auth,
            cloud_auth_url: Some(config.cloud.web_base_url.clone()),
            ..talos_app_server::AppServerConfig::default()
        },
        max_incoming_frame_bytes,
    )
    .await
    .map_err(|error| {
        TalosError::internal_with_source(
            "App-server failed to serve the connection; technical details were withheld.",
            error,
        )
    })
}

/// Product capability discovery reports assembly, independently of account settings.
#[cfg(any(feature = "server", feature = "relay-client", test))]
pub(crate) fn product_capability_routes(_policy: talos_types::RuntimePolicy) -> axum::Router {
    axum::Router::new().route(
        "/v1/capabilities",
        axum::routing::get(move || async move {
            axum::Json(talos_types::ApiResponse::success(
                talos_app_protocol::requests::ServerCapabilities {
                    relay: false,
                    session_artifacts: SESSION_ARTIFACTS,
                    swarm: true,
                },
            ))
        }),
    )
}

async fn build_application_runtime_after_startup(
    config: Config,
    migration_dir: Option<&std::path::Path>,
    options: Option<&TalosServerOptions>,
    product: LocalProduct,
) -> TalosResult<TalosApplicationRuntime> {
    let runtime = application_runtime::build_application_runtime_with_policy(
        config,
        migration_dir,
        options
            .and_then(|options| options.session_ownership)
            .unwrap_or_default(),
        product,
        options
            .map(|options| options.computer_registration)
            .unwrap_or_default(),
    )
    .await?;
    // A blocked local listener must not take down the interactive host.
    if product != LocalProduct::Server {
        let http = talos_gateway_http::HttpServer::new(
            runtime.gateway.clone(),
            runtime.auth_service.clone(),
            runtime.config.clone(),
            "127.0.0.1",
            0,
        )
        .with_computer_router(Arc::new(desktop_cloud::PersonalComputerRouter::new(
            runtime.host.clone(),
        )));
        local_gateway::attach(&runtime, &http, false).await;
    }
    Ok(runtime)
}

fn desktop_session_options() -> TalosServerOptions {
    TalosServerOptions {
        session_ownership: Some(SessionOwnershipPolicy {
            kind: talos_error::SessionOwnerKind::Desktop,
        }),
        ..TalosServerOptions::default()
    }
}

fn apply_runtime_options(mut config: Config, options: Option<&TalosServerOptions>) -> Config {
    let Some(options) = options else {
        return config;
    };

    if let Some(host) = &options.host {
        config.gateway.host = host.clone();
    }
    if let Some(port) = options.port {
        config.gateway.port = port;
    }
    if let Some(logging_stdout) = options.logging_stdout {
        config.logging.stdout = logging_stdout;
    }

    config
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

#[cfg(test)]
mod agent_inventory_isolation_tests;

pub use talos_browser::run_stdio as run_browser_mcp;
