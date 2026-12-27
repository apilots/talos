//! Profile-local attachment to the existing host, independent of its public listener.
use crate::TalosApplicationRuntime;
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

pub(super) async fn attach(
    runtime: &TalosApplicationRuntime,
    http: &talos_gateway_http::HttpServer,
    server: bool,
) {
    let router = if server {
        let token = match runtime.host.local_gateway.system_token().await {
            Ok(token) => token,
            Err(error) => {
                talos_logging::report_error(&error);
                return;
            }
        };
        http.local_server_router(runtime.host_id(), token.clone())
    } else {
        http.local_router()
    };
    let result = listen(
        &runtime.config.talos_paths().talos_home,
        server,
        router,
        runtime.host.drain_started.clone(),
        runtime.resource_stop.clone(),
    )
    .await;
    match result {
        Ok(task) => runtime.host.local_gateway.install(task).await,
        Err(error) => talos_logging::report_error(&error),
    }
}

async fn listen(
    home: &std::path::Path,
    server: bool,
    router: axum::Router,
    drain: CancellationToken,
    stop: CancellationToken,
) -> TalosResult<tokio::task::JoinHandle<()>> {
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
    Ok(tokio::spawn(async move {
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
                            .serve_connection(TokioIo::new(stream), service);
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
    }))
}

fn bind_error(error: std::io::Error) -> TalosError {
    TalosError::internal_with_source("Bind local Gateway.", error)
}

#[cfg(test)]
#[path = "local_gateway_tests.rs"]
mod tests;
