//! Outbound Computer connection session runner over `ConnectionsClient`.

use std::{path::Path, time::Duration};

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{ConnectionAuth, ConnectionRegisterRequest, NodeHealth, NodeSystemInfo};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{interval_at, sleep, sleep_until, Instant},
};
use tokio_util::sync::CancellationToken;

use crate::connections_client::ConnectionsClient;

const RETRY_INTERVAL: Duration = Duration::from_secs(5);
const SHUTDOWN_UNREGISTER_TIMEOUT: Duration = Duration::from_secs(10);

/// TLS trust configuration for outbound Connections and Relay clients.
#[derive(Debug, Clone, Default)]
pub struct RelayTlsTrust {
    pub ca_pem: Option<String>,
}

impl RelayTlsTrust {
    pub fn from_ca_file(path: Option<&Path>) -> TalosResult<Self> {
        let ca_pem = path
            .map(|path| {
                std::fs::read_to_string(path).map_err(|error| {
                    TalosError::from_source(
                        ErrorCode::InvalidRequest,
                        "Cannot read relay TLS CA file.",
                        error,
                    )
                })
            })
            .transpose()?;
        Ok(Self { ca_pem })
    }

    pub fn from_pem(pem: impl Into<String>) -> Self {
        Self {
            ca_pem: Some(pem.into()),
        }
    }

    pub fn ca_pem(&self) -> Option<&str> {
        self.ca_pem.as_deref()
    }
}

/// Active lease update published by [`ConnectionsSession`].
/// Intentionally omits `Debug` because `auth.token` is a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectionLeaseUpdate {
    pub auth: ConnectionAuth,
    pub owner_user_id: String,
    pub lease_expires_at: i64,
}

/// Manages outbound registration, periodic lease renewal and heartbeats, and
/// graceful unregister for a Computer connection.
pub struct ConnectionsSession {
    client: ConnectionsClient,
    node_id: String,
    shutdown: CancellationToken,
    leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
    task: JoinHandle<Option<ConnectionAuth>>,
}

impl ConnectionsSession {
    pub fn start(
        client: ConnectionsClient,
        credential: ConnectionAuth,
        system_info: Option<NodeSystemInfo>,
    ) -> Self {
        let node_id = credential.node_id.clone();
        let shutdown = CancellationToken::new();
        let (leases_tx, leases) = watch::channel(None);
        let task = tokio::spawn(run_session(
            client.clone(),
            credential,
            system_info,
            shutdown.clone(),
            leases_tx,
        ));
        Self {
            client,
            node_id,
            shutdown,
            leases,
            task,
        }
    }

    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    pub fn endpoint(&self) -> &str {
        self.client.base_url()
    }

    pub fn lease_updates(&self) -> watch::Receiver<Option<ConnectionLeaseUpdate>> {
        self.leases.clone()
    }

    pub fn is_connected(&self) -> bool {
        self.leases.borrow().is_some()
    }

    pub async fn shutdown(self) -> TalosResult<()> {
        self.shutdown.cancel();
        let active_lease = self.task.await.map_err(|error| {
            TalosError::internal_with_source("Connection session task failed.", error)
        })?;
        if let Some(lease) = active_lease {
            let result = match tokio::time::timeout(
                SHUTDOWN_UNREGISTER_TIMEOUT,
                self.client.unregister(&lease),
            )
            .await
            {
                Ok(result) => result,
                Err(error) => Err(TalosError::from_source(
                    ErrorCode::Timeout,
                    "Connection unregister timed out.",
                    error,
                )),
            };
            match result {
                Ok(_) => {}
                // A revoked registration or unreachable Server has already stopped admission.
                // Report its failure, but do not block shutdown or owner recovery.
                Err(error)
                    if matches!(
                        error.error_code(),
                        ErrorCode::Unauthenticated
                            | ErrorCode::PermissionDenied
                            | ErrorCode::ResourceExpired
                            | ErrorCode::ServiceUnavailable
                            | ErrorCode::Timeout
                    ) =>
                {
                    talos_logging::report_error(&error);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub async fn verify_saved_credential(
        client: &ConnectionsClient,
        credential: &ConnectionAuth,
        system_info: Option<NodeSystemInfo>,
    ) -> TalosResult<()> {
        let registered = client
            .register(credential, ConnectionRegisterRequest { system_info })
            .await?;
        let lease_auth = ConnectionAuth {
            node_id: registered.node_id,
            token: registered.lease_token,
        };
        let _ = client.unregister(&lease_auth).await;
        Ok(())
    }
}

async fn run_session(
    client: ConnectionsClient,
    credential: ConnectionAuth,
    system_info: Option<NodeSystemInfo>,
    shutdown: CancellationToken,
    leases_tx: watch::Sender<Option<ConnectionLeaseUpdate>>,
) -> Option<ConnectionAuth> {
    let active_lease =
        run_registered(&client, &credential, &system_info, &shutdown, &leases_tx).await;
    leases_tx.send_replace(None);
    active_lease
}

async fn run_registered(
    client: &ConnectionsClient,
    credential: &ConnectionAuth,
    system_info: &Option<NodeSystemInfo>,
    shutdown: &CancellationToken,
    leases_tx: &watch::Sender<Option<ConnectionLeaseUpdate>>,
) -> Option<ConnectionAuth> {
    'registered: loop {
        let registered = register_until_success(client, credential, system_info, shutdown).await?;
        let mut update = ConnectionLeaseUpdate {
            auth: ConnectionAuth {
                node_id: registered.node_id,
                token: registered.lease_token,
            },
            owner_user_id: registered.owner_user_id,
            lease_expires_at: registered.lease_expires_at,
        };
        if shutdown.is_cancelled() {
            return Some(update.auth);
        }
        leases_tx.send_replace(Some(update.clone()));

        let heartbeat_interval = Duration::from_secs(registered.heartbeat_interval_secs.max(1));
        let mut renew_before_secs = registered.renew_before_secs;
        let mut local_deadline = local_expiry_instant(update.lease_expires_at);
        let mut renew_at = next_renew_instant(update.lease_expires_at, renew_before_secs);
        let mut heartbeat = interval_at(Instant::now() + heartbeat_interval, heartbeat_interval);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => {
                    return (Instant::now() < local_deadline).then_some(update.auth);
                }
                _ = sleep_until(local_deadline) => {
                    leases_tx.send_replace(None);
                    tracing::warn!(node_id = %credential.node_id, "Connection lease expired locally; re-registering");
                    continue 'registered;
                }
                _ = heartbeat.tick() => {
                    let result = tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => {
                            return (Instant::now() < local_deadline).then_some(update.auth);
                        }
                        result = tokio::time::timeout_at(
                            local_deadline,
                            client.heartbeat(&update.auth, NodeHealth::Healthy),
                        ) => result.unwrap_or_else(|_| {
                            Err(TalosError::new(
                                ErrorCode::ResourceExpired,
                                "Connection lease expired locally.",
                            ))
                        }),
                    };
                    match result {
                        Ok(hb) => {
                            if hb.lease_expires_at != update.lease_expires_at {
                                update.lease_expires_at = hb.lease_expires_at;
                                local_deadline = local_expiry_instant(update.lease_expires_at);
                                leases_tx.send_replace(Some(update.clone()));
                            }
                        }
                        Err(error) if is_lease_invalidated(&error) => {
                            leases_tx.send_replace(None);
                            continue 'registered;
                        }
                        Err(error) if is_transient(&error) => {
                            talos_logging::report_error(&error);
                        }
                        Err(error) => {
                            talos_logging::report_error(&error);
                            leases_tx.send_replace(None);
                            return None;
                        }
                    }
                }
                _ = sleep_until(renew_at) => {
                    let result = tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => {
                            return (Instant::now() < local_deadline).then_some(update.auth);
                        }
                        result = tokio::time::timeout_at(
                            local_deadline,
                            client.renew_lease(&update.auth),
                        ) => result.unwrap_or_else(|_| {
                            Err(TalosError::new(
                                ErrorCode::ResourceExpired,
                                "Connection lease expired locally.",
                            ))
                        }),
                    };
                    match result {
                        Ok(renewed) => {
                            update = ConnectionLeaseUpdate {
                                auth: ConnectionAuth {
                                    node_id: renewed.node_id,
                                    token: renewed.lease_token,
                                },
                                owner_user_id: renewed.owner_user_id,
                                lease_expires_at: renewed.lease_expires_at,
                            };
                            renew_before_secs = renewed.renew_before_secs;
                            local_deadline = local_expiry_instant(update.lease_expires_at);
                            renew_at = next_renew_instant(update.lease_expires_at, renew_before_secs);
                            leases_tx.send_replace(Some(update.clone()));
                        }
                        Err(error) if is_lease_invalidated(&error) => {
                            leases_tx.send_replace(None);
                            continue 'registered;
                        }
                        Err(error) if is_transient(&error) => {
                            talos_logging::report_error(&error);
                            renew_at = (Instant::now() + RETRY_INTERVAL).min(local_deadline);
                        }
                        Err(error) => {
                            talos_logging::report_error(&error);
                            leases_tx.send_replace(None);
                            return None;
                        }
                    }
                }
            }
        }
    }
}

async fn register_until_success(
    client: &ConnectionsClient,
    credential: &ConnectionAuth,
    system_info: &Option<NodeSystemInfo>,
    shutdown: &CancellationToken,
) -> Option<talos_types::ConnectionLeaseResponse> {
    loop {
        if shutdown.is_cancelled() {
            return None;
        }
        let result = client
            .register(
                credential,
                ConnectionRegisterRequest {
                    system_info: system_info.clone(),
                },
            )
            .await;
        match result {
            Ok(lease) => return Some(lease),
            Err(error) if is_transient(&error) => {
                talos_logging::report_error(&error);
                tokio::select! {
                    _ = shutdown.cancelled() => return None,
                    _ = sleep(RETRY_INTERVAL) => {}
                }
            }
            Err(error) => {
                talos_logging::report_error(&error);
                return None;
            }
        }
    }
}

fn local_expiry_instant(lease_expires_at: i64) -> Instant {
    let now = chrono::Utc::now().timestamp();
    let remaining_secs = lease_expires_at.saturating_sub(now).max(1) as u64;
    Instant::now() + Duration::from_secs(remaining_secs)
}

fn next_renew_instant(lease_expires_at: i64, renew_before_secs: u64) -> Instant {
    let now = chrono::Utc::now().timestamp();
    let remaining_secs = lease_expires_at.saturating_sub(now).max(1) as u64;
    let delay_secs = remaining_secs.saturating_sub(renew_before_secs).max(1);
    Instant::now() + Duration::from_secs(delay_secs)
}

fn is_lease_invalidated(error: &TalosError) -> bool {
    error.is_code(ErrorCode::ResourceExpired) || error.is_code(ErrorCode::Unauthenticated)
}

fn is_transient(error: &TalosError) -> bool {
    error.is_code(ErrorCode::ServiceUnavailable)
        || error.is_code(ErrorCode::Timeout)
        || error.is_code(ErrorCode::Cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    use axum::{routing::post, Json, Router};
    use talos_error::ApiError;
    use talos_types::{
        ApiResponse, ConnectionHeartbeatResponse, ConnectionLeaseResponse,
        ConnectionUnregisterResponse, PATH_CONNECTION_HEARTBEAT, PATH_CONNECTION_REGISTER,
        PATH_CONNECTION_RENEW_LEASE, PATH_CONNECTION_UNREGISTER,
    };

    async fn spawn_test_server(router: Router) -> (String, JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (endpoint, handle)
    }

    #[test]
    fn relay_tls_trust_handles_pem_and_ca_file() {
        let default = RelayTlsTrust::default();
        assert_eq!(default.ca_pem(), None);

        let from_pem = RelayTlsTrust::from_pem("-----BEGIN CERTIFICATE-----\nTEST\n");
        assert_eq!(
            from_pem.ca_pem(),
            Some("-----BEGIN CERTIFICATE-----\nTEST\n")
        );

        let none_file = RelayTlsTrust::from_ca_file(None).unwrap();
        assert_eq!(none_file.ca_pem(), None);

        let dir = tempfile::tempdir().unwrap();
        let ca_path = dir.path().join("ca.pem");
        std::fs::write(&ca_path, "PEM-CONTENT").unwrap();
        let loaded = RelayTlsTrust::from_ca_file(Some(&ca_path)).unwrap();
        assert_eq!(loaded.ca_pem(), Some("PEM-CONTENT"));

        let missing = RelayTlsTrust::from_ca_file(Some(&dir.path().join("missing.pem")));
        assert!(missing.unwrap_err().is_code(ErrorCode::InvalidRequest));
    }

    #[tokio::test]
    async fn session_registers_publishes_lease_heartbeats_and_unregisters_on_shutdown() {
        let register_count = Arc::new(AtomicUsize::new(0));
        let heartbeat_count = Arc::new(AtomicUsize::new(0));
        let unregister_count = Arc::new(AtomicUsize::new(0));

        let reg_c = Arc::clone(&register_count);
        let hb_c = Arc::clone(&heartbeat_count);
        let unreg_c = Arc::clone(&unregister_count);

        let router = Router::new()
            .route(
                PATH_CONNECTION_REGISTER,
                post(move || {
                    let reg_c = Arc::clone(&reg_c);
                    async move {
                        reg_c.fetch_add(1, Ordering::SeqCst);
                        Json(ApiResponse::success(ConnectionLeaseResponse {
                            node_id: "node-1".into(),
                            owner_user_id: "owner-1".into(),
                            lease_token: "lease-tok-1".into(),
                            lease_expires_at: chrono::Utc::now().timestamp() + 90,
                            heartbeat_interval_secs: 1,
                            renew_before_secs: 30,
                        }))
                    }
                }),
            )
            .route(
                PATH_CONNECTION_HEARTBEAT,
                post(move || {
                    let hb_c = Arc::clone(&hb_c);
                    async move {
                        hb_c.fetch_add(1, Ordering::SeqCst);
                        Json(ApiResponse::success(ConnectionHeartbeatResponse {
                            lease_expires_at: chrono::Utc::now().timestamp() + 90,
                        }))
                    }
                }),
            )
            .route(
                PATH_CONNECTION_RENEW_LEASE,
                post(|| async {
                    Json(ApiResponse::success(ConnectionLeaseResponse {
                        node_id: "node-1".into(),
                        owner_user_id: "owner-1".into(),
                        lease_token: "lease-tok-2".into(),
                        lease_expires_at: chrono::Utc::now().timestamp() + 90,
                        heartbeat_interval_secs: 1,
                        renew_before_secs: 30,
                    }))
                }),
            )
            .route(
                PATH_CONNECTION_UNREGISTER,
                post(move || {
                    let unreg_c = Arc::clone(&unreg_c);
                    async move {
                        unreg_c.fetch_add(1, Ordering::SeqCst);
                        Json(ApiResponse::success(ConnectionUnregisterResponse {
                            unregistered: true,
                        }))
                    }
                }),
            );

        let (endpoint, server) = spawn_test_server(router).await;
        let client = ConnectionsClient::new(&endpoint, None).unwrap();
        let cred = ConnectionAuth {
            node_id: "node-1".into(),
            token: "cred-secret".into(),
        };

        let session = ConnectionsSession::start(client, cred, None);
        assert_eq!(session.node_id(), "node-1");
        assert_eq!(session.endpoint(), endpoint);

        let mut updates = session.lease_updates();
        tokio::time::timeout(Duration::from_secs(5), async {
            while updates.borrow_and_update().is_none() {
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();

        assert!(session.is_connected());
        let lease = updates.borrow().clone().unwrap();
        assert_eq!(lease.auth.node_id, "node-1");
        assert_eq!(lease.auth.token, "lease-tok-1");
        assert_eq!(lease.owner_user_id, "owner-1");

        tokio::time::timeout(Duration::from_secs(5), async {
            while heartbeat_count.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();

        session.shutdown().await.unwrap();
        assert_eq!(register_count.load(Ordering::SeqCst), 1);
        assert_eq!(unregister_count.load(Ordering::SeqCst), 1);

        server.abort();
    }

    #[tokio::test]
    async fn verify_saved_credential_registers_and_unregisters_cleanly() {
        let unregister_count = Arc::new(AtomicUsize::new(0));
        let unreg_c = Arc::clone(&unregister_count);

        let router = Router::new()
            .route(
                PATH_CONNECTION_REGISTER,
                post(|Json(_body): Json<ConnectionRegisterRequest>| async move {
                    Json(ApiResponse::success(ConnectionLeaseResponse {
                        node_id: "node-verify".into(),
                        owner_user_id: "owner-1".into(),
                        lease_token: "ephemeral-lease".into(),
                        lease_expires_at: chrono::Utc::now().timestamp() + 90,
                        heartbeat_interval_secs: 15,
                        renew_before_secs: 30,
                    }))
                }),
            )
            .route(
                PATH_CONNECTION_UNREGISTER,
                post(move || {
                    let unreg_c = Arc::clone(&unreg_c);
                    async move {
                        unreg_c.fetch_add(1, Ordering::SeqCst);
                        Json(ApiResponse::success(ConnectionUnregisterResponse {
                            unregistered: true,
                        }))
                    }
                }),
            );

        let (endpoint, server) = spawn_test_server(router).await;
        let client = ConnectionsClient::new(&endpoint, None).unwrap();
        let cred = ConnectionAuth {
            node_id: "node-verify".into(),
            token: "cred-secret".into(),
        };

        ConnectionsSession::verify_saved_credential(&client, &cred, None)
            .await
            .unwrap();
        assert_eq!(unregister_count.load(Ordering::SeqCst), 1);

        server.abort();

        let err_router = Router::new().route(
            PATH_CONNECTION_REGISTER,
            post(|| async {
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    Json(ApiResponse::<ConnectionLeaseResponse>::error(
                        ApiError::with_message(ErrorCode::Unauthenticated, "Rejected"),
                    )),
                )
            }),
        );
        let (err_endpoint, err_server) = spawn_test_server(err_router).await;
        let err_client = ConnectionsClient::new(&err_endpoint, None).unwrap();
        let err = ConnectionsSession::verify_saved_credential(&err_client, &cred, None)
            .await
            .unwrap_err();
        assert!(err.is_code(ErrorCode::Unauthenticated));
        err_server.abort();
    }
}
