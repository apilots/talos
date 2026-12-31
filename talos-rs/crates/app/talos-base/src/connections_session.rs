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
    route_state_hints: watch::Receiver<Option<u64>>,
    #[cfg(feature = "relay-client")]
    pinned_route_mode: crate::connector_supervisor::PinnedRouteModeSlot,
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
        let (hints_tx, route_state_hints) = watch::channel(None);
        let task = tokio::spawn(run_session(
            client.clone(),
            credential,
            system_info,
            shutdown.clone(),
            leases_tx,
            hints_tx,
        ));
        Self {
            client,
            node_id,
            shutdown,
            leases,
            route_state_hints,
            #[cfg(feature = "relay-client")]
            pinned_route_mode: std::sync::Arc::new(std::sync::Mutex::new(None)),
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

    /// Watch optional desired route-state revision hints received on heartbeat
    /// response headers (`x-talos-route-state-revision`).
    pub fn route_state_hints(&self) -> watch::Receiver<Option<u64>> {
        self.route_state_hints.clone()
    }

    #[cfg(feature = "relay-client")]
    pub(crate) fn pinned_route_mode(&self) -> crate::connector_supervisor::PinnedRouteModeSlot {
        std::sync::Arc::clone(&self.pinned_route_mode)
    }

    #[cfg(feature = "relay-client")]
    pub(crate) fn product_stop(&self) -> CancellationToken {
        self.shutdown.child_token()
    }

    pub fn is_connected(&self) -> bool {
        self.leases.borrow().is_some()
    }

    pub(crate) fn cancel(&self) {
        self.shutdown.cancel();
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
        _system_info: Option<NodeSystemInfo>,
    ) -> TalosResult<()> {
        client.verify(credential).await?;
        Ok(())
    }
}

async fn run_session(
    client: ConnectionsClient,
    credential: ConnectionAuth,
    system_info: Option<NodeSystemInfo>,
    shutdown: CancellationToken,
    leases_tx: watch::Sender<Option<ConnectionLeaseUpdate>>,
    hints_tx: watch::Sender<Option<u64>>,
) -> Option<ConnectionAuth> {
    let active_lease = run_registered(
        &client,
        &credential,
        &system_info,
        &shutdown,
        &leases_tx,
        &hints_tx,
    )
    .await;
    leases_tx.send_replace(None);
    hints_tx.send_replace(None);
    active_lease
}

async fn run_registered(
    client: &ConnectionsClient,
    credential: &ConnectionAuth,
    system_info: &Option<NodeSystemInfo>,
    shutdown: &CancellationToken,
    leases_tx: &watch::Sender<Option<ConnectionLeaseUpdate>>,
    hints_tx: &watch::Sender<Option<u64>>,
) -> Option<ConnectionAuth> {
    'registered: loop {
        hints_tx.send_replace(None);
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
                            client.heartbeat_with_route_hint(&update.auth, NodeHealth::Healthy),
                        ) => result.unwrap_or_else(|_| {
                            Err(TalosError::new(
                                ErrorCode::ResourceExpired,
                                "Connection lease expired locally.",
                            ))
                        }),
                    };
                    match result {
                        Ok((hb, route_hint)) => {
                            if let Some(hint) = route_hint {
                                hints_tx.send_replace(Some(hint));
                            }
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
#[path = "connections_session_tests.rs"]
mod tests;
