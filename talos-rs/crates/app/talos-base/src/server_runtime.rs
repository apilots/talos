//! Assemble the existing cloud product, control plane and optional Relay.
use super::*;
use crate::channel_server::ChannelServer;
use talos_channel::TelegramChannel;
use talos_gateway_http::{HttpServer, ServerLifecycle, ServerLifecycleState};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use webui::resolve_packaged_webui_dir;

pub struct TalosServerRuntime {
    auth_service: Arc<dyn AuthService>,
    service: Arc<TalosService>,
    pub(super) host: Arc<application_host::ApplicationHost>,
    http_server: HttpServer,
    channel_server: Option<ChannelServer>,
    gateway_url: String,
    shutdown_token: CancellationToken,
    lifecycle: Arc<ServerLifecycle>,
    automation: Automation,
    _native_job_host: Arc<dyn talos_service::NativeJobHost>,
    execution_host: Option<Arc<talos_service::ExecutionHost>>,
    resource_stop: tokio_util::sync::CancellationToken,
    _resource_stop_guard: Arc<tokio_util::sync::DropGuard>,
    connections_session:
        Arc<tokio::sync::Mutex<Option<crate::connections_session::ConnectionsSession>>>,
}

// Allow cooperative execution source/Browser preparation to finish before the
// execution/product drains, MCP cleanup, and gateway shutdown complete.
const SERVER_SHUTDOWN_WAIT_TIMEOUT: Duration = Duration::from_secs(900);

pub async fn run_server() -> TalosResult<()> {
    let _log_guard = startup::prepare_startup(None)?;
    async {
        let config = load_runtime_config()?;
        let config_source = resolve_config_source_path(&config);
        let mut server_options = TalosServerOptions::default();
        log_config_source(config_source);
        server_options.webui_dir = resolve_packaged_webui_dir();
        info!(
            "Starting Talos server at {}:{}",
            config.gateway.host, config.gateway.port
        );

        let server = start_server_after_startup(config, Some(server_options), None).await?;
        server.run().await
    }
    .await
    .inspect_err(talos_logging::report_error)
}

#[derive(Clone)]
pub struct TalosServerHandle {
    shutdown_token: CancellationToken,
    lifecycle: Arc<ServerLifecycle>,
    wait_timeout: Duration,
}

impl TalosServerHandle {
    pub async fn shutdown(&self) -> TalosResult<()> {
        if self.lifecycle.current() == ServerLifecycleState::Stopped {
            return Ok(());
        }

        self.shutdown_token.cancel();

        let mut updates = self.lifecycle.subscribe();
        let wait_timeout = self.wait_timeout;
        tokio::time::timeout(wait_timeout, async move {
            loop {
                if *updates.borrow_and_update() == ServerLifecycleState::Stopped {
                    return Ok(());
                }
                updates.changed().await.map_err(|_| {
                    TalosError::internal(
                        "server runtime stopped before reporting shutdown completion",
                    )
                })?;
            }
        })
        .await
        .map_err(|_| {
            TalosError::internal("Server shutdown exceeded its configured timeout.").context(
                format!(
                    "server shutdown timed out after {} secs",
                    wait_timeout.as_secs()
                ),
            )
        })?
    }
}

impl TalosServerRuntime {
    pub fn handle(&self) -> TalosServerHandle {
        TalosServerHandle {
            shutdown_token: self.shutdown_token.clone(),
            lifecycle: self.lifecycle.clone(),
            wait_timeout: SERVER_SHUTDOWN_WAIT_TIMEOUT,
        }
    }

    pub fn gateway_url(&self) -> &str {
        &self.gateway_url
    }

    pub async fn run(self) -> TalosResult<()> {
        let TalosServerRuntime {
            auth_service,
            service,
            host,
            http_server,
            channel_server,
            gateway_url: _,
            shutdown_token,
            lifecycle,
            automation,
            execution_host,
            resource_stop,
            _resource_stop_guard,
            connections_session,
            _native_job_host,
            ..
        } = self;

        let signal_shutdown = shutdown_token.clone();
        let signal_task = tokio::spawn(async move {
            application_automation::shutdown_signal().await;
            signal_shutdown.cancel();
        });

        let quiesce_lifecycle = lifecycle.clone();
        let quiesce_shutdown = shutdown_token.clone();
        let quiesce_task = tokio::spawn(async move {
            quiesce_shutdown.cancelled().await;
            if !quiesce_lifecycle.current().is_quiescing_or_later() {
                quiesce_lifecycle.store(ServerLifecycleState::Quiescing);
            }
        });

        let mut tasks = JoinSet::new();
        let shutdown_token_for_http = shutdown_token.clone();
        tasks.spawn(async move { http_server.run_with_shutdown(shutdown_token_for_http).await });
        if let Some(channel_server) = channel_server {
            tasks.spawn(async move { channel_server.run().await });
        }
        if let Some(transport) = execution_host.clone() {
            tasks.spawn(async move {
                transport.stopped().await;
                transport.shutdown().await
            });
        }
        let result = match tasks.join_next().await {
            Some(Ok(result)) => result,
            Some(Err(error)) => Err(TalosError::internal_with_source(
                "server task join error; technical details were withheld.",
                error,
            )),
            None => Ok(()),
        };
        shutdown_token.cancel();
        host.shutdown_refreshes().await;
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}

        signal_task.abort();
        quiesce_task.abort();

        let reconciliation_result = host.stop_background_reconciliation().await;
        let scheduler_result = match &execution_host {
            Some(host) => host.stop_automation().await,
            None => Ok(()),
        };
        let scheduler_result =
            application_automation::combine(scheduler_result, reconciliation_result);
        let background_result = match &host.execution {
            Some(execution) => execution.shutdown_background_tasks().await,
            None => Ok(()),
        };
        let shutdown_result = application_automation::shutdown_server(
            host.execution.as_ref(),
            &automation,
            &service,
            &lifecycle,
        )
        .await;
        let registration = match connections_session.lock().await.take() {
            Some(registration) => registration.shutdown().await,
            None => Ok(()),
        };
        let result = application_automation::combine(result, scheduler_result);
        let result = application_automation::combine(result, registration);
        let result = application_automation::combine(result, background_result);
        let result = match &host.execution {
            Some(execution) => {
                application_automation::combine(result, execution.browser().shutdown().await)
            }
            None => result,
        };
        let result = application_automation::combine(result, host.shutdown().await);
        let result = application_automation::combine(result, shutdown_result);
        let result = match &execution_host {
            Some(host) => application_automation::combine(result, host.shutdown().await),
            None => result,
        };
        auth_service.shutdown().await;
        {
            resource_stop.cancel();
            result
        }
    }
}

pub(super) async fn start_server_after_startup(
    config: Config,
    options: Option<TalosServerOptions>,
    migration_dir: Option<&std::path::Path>,
) -> TalosResult<TalosServerRuntime> {
    let config = apply_runtime_options(config, options.as_ref());
    config.validate_runtime()?;
    let runtime = build_application_runtime_after_startup(
        config.clone(),
        migration_dir,
        options.as_ref(),
        crate::LocalProduct::Server,
    )
    .await?;

    let mut http_server = HttpServer::new(
        runtime.service.clone(),
        runtime.event_service.clone(),
        runtime.auth_service.clone(),
        config.clone(),
        config.gateway.host.clone(),
        config.gateway.port,
    )
    .with_routes(product_capability_routes(
        talos_types::RuntimePolicy::SharedServer,
    ));

    let auth_disabled = options
        .as_ref()
        .and_then(|value| value.auth_disabled)
        .unwrap_or(!config.gateway.auth);

    if auth_disabled {
        http_server = http_server.with_auth_disabled(true);
    }

    if let Some(webui_dir) = options.as_ref().and_then(|value| value.webui_dir.clone()) {
        http_server = http_server.with_webui_dir(webui_dir);
    }

    let shutdown_token = CancellationToken::new();
    http_server = server_routing::ServerComputerRouter::assemble(
        http_server,
        runtime.host.clone(),
        shutdown_token.clone(),
    );

    let enable_channels = options
        .as_ref()
        .and_then(|value| value.enable_channels)
        .unwrap_or(true);
    let channel_server = if enable_channels {
        let mut channel_server =
            ChannelServer::new(Arc::new(config.clone()), runtime.service.clone());
        channel_server.register(Box::new(TelegramChannel::new()));
        Some(channel_server)
    } else {
        None
    };

    Ok(TalosServerRuntime {
        auth_service: runtime.auth_service,
        service: runtime.service,
        host: runtime.host,
        gateway_url: format!("http://{}:{}", config.gateway.host, config.gateway.port),
        shutdown_token,
        lifecycle: http_server.lifecycle(),
        automation: runtime.automation,
        _native_job_host: runtime._native_job_host,
        execution_host: runtime.execution_host,
        resource_stop: runtime.resource_stop,
        _resource_stop_guard: runtime._resource_stop_guard,
        connections_session: runtime.connections_session,
        http_server,
        channel_server,
    })
}

#[cfg(test)]
#[path = "server_runtime_tests.rs"]
mod tests;
