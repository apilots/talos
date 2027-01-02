//! Profile-local attachment to the existing host, independent of its public listener.
use crate::application_host::ApplicationHost;
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use std::sync::Arc;
use talos_error::{TalosError, TalosResult};
use talos_gateway_http::SystemToken;
use talos_sdk::LocalGatewayRegistration;
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct LocalGatewaySlot {
    system_token: tokio::sync::OnceCell<SystemToken>,
    task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl LocalGatewaySlot {
    /// A single credential for this Server lifetime, never written to the registration.
    pub(crate) async fn system_token(&self) -> TalosResult<&SystemToken> {
        self.system_token
            .get_or_try_init(|| async { SystemToken::generate() })
            .await
    }

    pub(crate) async fn install(&self, task: tokio::task::JoinHandle<()>) {
        *self.task.lock().await = Some(task);
    }

    pub(crate) async fn stop(&self) {
        if let Some(mut listener) = self.task.lock().await.take() {
            // Allow admitted requests to finish before tearing down their services.
            if tokio::time::timeout(std::time::Duration::from_secs(5), &mut listener)
                .await
                .is_err()
            {
                listener.abort();
                let _ = listener.await;
            }
        }
    }
}

pub(super) async fn attach(host: &Arc<ApplicationHost>, host_id: &str, stop: &CancellationToken) {
    let server = host.runtime_policy == talos_types::RuntimePolicy::SharedServer;
    let http = talos_gateway_http::HttpServer::new(
        host.gateway.clone(),
        host.auth_service.clone(),
        host.config.clone(),
        "127.0.0.1",
        0,
    );
    let (router, token) = if server {
        #[cfg(feature = "server")]
        let http = http.with_computer_router(Arc::new(
            crate::server_routing::ServerComputerRouter::new(host.clone()),
        ));
        let token = match host.local_gateway.system_token().await {
            Ok(token) => token,
            Err(error) => {
                talos_logging::report_error(&error);
                return;
            }
        };
        (
            http.local_server_router(host_id, token.clone()),
            Some(token.expose_secret()),
        )
    } else {
        let personal_router = Arc::new(crate::desktop_cloud::PersonalComputerRouter::new(
            host.clone(),
        ));
        let http = http.with_computer_router(personal_router.clone());
        let router = http.local_router().route(
            "/v1/desktop/stream",
            axum::routing::get(crate::desktop_cloud::personal_desktop_stream_handler)
                .with_state(personal_router),
        );
        (router, None)
    };
    let result = listen(
        &host.config.talos_paths().talos_home,
        server,
        router,
        host.drain_started.clone(),
        stop.clone(),
    )
    .await;
    match result {
        Ok((port, task)) => {
            if let Some(execution) = &host.execution {
                execution.harness_gateway.attach(
                    &host.config.talos_paths().talos_home,
                    port,
                    token,
                );
                execution
                    .harness_gateway
                    .install_worktree_handler(|gateway, args, session| {
                        Box::pin(run_worktree(gateway, args, session))
                    });
            }
            host.local_gateway.install(task).await;
        }
        Err(error) => talos_logging::report_error(&error),
    }
}

// Only the original, approved arguments reach this parser. Never use a child
// process's stdout to select a Gateway, operation, or target Session.
fn local_worktree(
    args: Vec<String>,
    session: &str,
) -> TalosResult<talos_types::GitWorktreeRequest> {
    use talos_types::GitWorktreeRequest::*;
    let denied = || {
        TalosError::new(
            talos_error::ErrorCode::PermissionDenied,
            "Use a standalone talos worktree command with the current Session ID.",
        )
    };
    let Ok(talos_cli::Mode::Gateway(api)) =
        talos_cli::parse(std::iter::once("talos".to_owned()).chain(args))
    else {
        return Err(denied());
    };
    let request = api.local_worktree().ok_or_else(denied)?;
    match &request {
        Status { session_id }
        | List { session_id }
        | SwitchStatus { session_id, .. }
        | Defer { session_id, .. }
        | Remove { session_id, .. }
        | Create { session_id, .. }
        | Rebind { session_id, .. }
        | Unbind { session_id }
            if session_id == session =>
        {
            Ok(request)
        }
        _ => Err(denied()),
    }
}

async fn run_worktree(
    gateway: talos_types::harness_gateway::HarnessGateway,
    args: Vec<String>,
    session: String,
) -> TalosResult<String> {
    use talos_sdk::GatewayClient;
    let request = local_worktree(args, &session)?;
    let mut client = talos_sdk::connect_harness(&gateway).await?;
    let response = client.manage_git_worktree(request).await;
    let shutdown = client.shutdown().await;
    let response = response?;
    shutdown?;
    serde_json::to_string_pretty(&response)
        .map_err(|e| TalosError::internal_with_source("Cannot render worktree response", e))
}

async fn listen(
    home: &std::path::Path,
    server: bool,
    router: axum::Router,
    drain: CancellationToken,
    stop: CancellationToken,
) -> TalosResult<(u16, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(bind_error)?;
    let port = listener.local_addr().map_err(bind_error)?.port();
    let identity = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])
        .map_err(|e| TalosError::internal_with_source("Create local Gateway identity.", e))?;
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .and_then(|builder| {
        builder
            .with_no_client_auth()
            .with_single_cert(vec![identity.cert.der().clone()], key.into())
    })
    .map_err(|e| TalosError::internal_with_source("Configure local Gateway TLS.", e))?;
    let acceptor = TlsAcceptor::from(Arc::new(tls));
    let registration = LocalGatewayRegistration::publish(home, port, identity.cert.pem(), server)?;
    let task = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = drain.cancelled() => break,
                _ = stop.cancelled() => return,
                Some(_) = connections.join_next() => {},
                accepted = listener.accept(), if connections.len() < 64 => {
                    let (socket, _) = match accepted {
                        Ok(pair) => pair,
                        Err(error) => {
                            talos_logging::report_error(&TalosError::internal_with_source(
                                "Accept local Gateway connection.", error,
                            ));
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                            continue;
                        }
                    };
                    let tls = acceptor.clone();
                    let service = TowerToHyperService::new(router.clone());
                    let drain = drain.clone();
                    connections.spawn(async move {
                        let handshake = tokio::time::timeout(
                            std::time::Duration::from_secs(5), tls.accept(socket),
                        );
                        let stream = tokio::select! {
                            _ = drain.cancelled() => return,
                            result = handshake => match result {
                                Ok(Ok(stream)) => stream,
                                _ => return,
                            },
                        };
                        let connection = hyper::server::conn::http1::Builder::new()
                            .timer(hyper_util::rt::TokioTimer::new())
                            .header_read_timeout(std::time::Duration::from_secs(10))
                            .serve_connection(TokioIo::new(stream), service)
                            .with_upgrades();
                        tokio::pin!(connection);
                        tokio::select! {
                            _ = &mut connection => {}
                            _ = drain.cancelled() => {
                                connection.as_mut().graceful_shutdown();
                                let _ = connection.await;
                            }
                        }
                    });
                }
            }
        }
        drop(registration);
        drop(listener);
        while !connections.is_empty() {
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = connections.join_next() => {}
            }
        }
    });
    Ok((port, task))
}

fn bind_error(error: std::io::Error) -> TalosError {
    TalosError::internal_with_source("Bind local Gateway.", error)
}

#[cfg(test)]
#[path = "local_gateway_tests.rs"]
mod tests;
