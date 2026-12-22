//! Host composition over original Stores, authenticated SDKs and notifications.
use std::{collections::HashMap, sync::Arc};

use talos_auth::RequestIdentity;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{node::DatabaseAgentNodeStore, session::DatabaseSessionStore};

pub(crate) struct ApplicationStores {
    #[cfg(test)]
    pub storage: Arc<dyn talos_storage::Storage>,
    pub sessions: Arc<DatabaseSessionStore>,
    pub nodes: Arc<DatabaseAgentNodeStore>,
}

#[cfg(feature = "relay-client")]
pub(crate) struct ProductRelayTask {
    pub handle: tokio::task::JoinHandle<()>,
    pub stop: tokio_util::sync::CancellationToken,
}

pub(crate) struct ApplicationHost {
    pub registration_policy: crate::ComputerRegistration,
    pub self_weak: std::sync::Weak<Self>,
    pub computer_directory: super::application_computer_directory::ComputerDirectory,
    pub registration_retirement: tokio::sync::Mutex<()>,
    #[cfg(feature = "relay-client")]
    pub product_router: axum::Router,
    #[cfg(feature = "relay-client")]
    pub product_relay: tokio::sync::Mutex<Option<ProductRelayTask>>,
    pub config: talos_config::Config,
    pub node_type: talos_types::NodeType,
    pub stores: Arc<ApplicationStores>,
    pub auth_service: Arc<dyn talos_auth::AuthService>,
    pub service: Arc<talos_service::TalosService>,
    pub worker: Option<talos_service::runtime::TalosWorker>,
    pub worker_registration:
        Arc<tokio::sync::Mutex<Option<crate::connections_session::ConnectionsSession>>>,
    pub worker_failures: tokio::sync::watch::Sender<Option<talos_error::ApiError>>,
    pub local_owner: std::sync::RwLock<Option<String>>,
    pub tokens: std::sync::RwLock<
        HashMap<
            String,
            Arc<std::sync::RwLock<super::application_management_host::AccountCredential>>,
        >,
    >,
    pub lifecycle: tokio::sync::Mutex<()>,
    pub agent_inventory: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub background: std::sync::Mutex<super::application_account_refresh::RefreshTasks>,
}

impl Drop for ApplicationHost {
    fn drop(&mut self) {
        if let Some(task) = self.agent_inventory.get_mut().take() {
            task.abort();
        }
        #[cfg(feature = "relay-client")]
        if let Some(relay) = self.product_relay.get_mut().take() {
            relay.stop.cancel();
            relay.handle.abort();
        }
    }
}

impl crate::TalosApplicationRuntime {
    pub async fn shutdown_host(&self) -> TalosResult<()> {
        self.host.shutdown().await
    }

    pub async fn connect_computer(
        &self,
        actor: &RequestIdentity,
        computer_id: &str,
    ) -> TalosResult<()> {
        self.host.connect_computer(actor, computer_id).await
    }
}

impl ApplicationHost {
    #[cfg(feature = "relay-client")]
    pub(crate) async fn stop_product_relay(&self) {
        if let Some(relay) = self.product_relay.lock().await.take() {
            relay.stop.cancel();
            if let Err(error) = relay.handle.await {
                if !error.is_cancelled() {
                    talos_logging::report_error(&TalosError::internal_with_source(
                        "Product relay task failed.",
                        error,
                    ));
                }
            }
        }
    }

    #[cfg(feature = "relay-client")]
    pub(crate) async fn refresh_product_relay(&self) -> TalosResult<()> {
        if self.node_type != talos_types::NodeType::Personal {
            return Ok(());
        }
        let mut task = self.product_relay.lock().await;
        if task
            .as_ref()
            .is_some_and(|relay| !relay.handle.is_finished())
        {
            return Ok(());
        }
        let Some(leases) = self
            .worker_registration
            .lock()
            .await
            .as_ref()
            .map(|registration| registration.lease_updates())
        else {
            return Ok(());
        };
        let config = self.config.reload()?;
        let Some(runner) = config.agent_node.runner else {
            return Ok(());
        };
        let tls = crate::connections_session::RelayTlsTrust::from_ca_file(
            runner
                .trusted_ca_file
                .as_deref()
                .or(config.cloud.agent_trusted_ca_file.as_deref()),
        )?;
        let stop = tokio_util::sync::CancellationToken::new();
        let handle = crate::relay_host::spawn_with_media(
            config.cloud.agent_base_url,
            tls,
            leases,
            self.product_router.clone(),
            Some(crate::relay_host::desktop_media_handler(
                self.service.clone(),
            )),
            stop.clone(),
        );
        *task = Some(ProductRelayTask { handle, stop });
        Ok(())
    }

    pub(crate) async fn shutdown(&self) -> TalosResult<()> {
        if let Some(task) = self.agent_inventory.lock().await.take() {
            task.abort();
            if let Err(error) = task.await {
                if !error.is_cancelled() {
                    talos_logging::report_error(&TalosError::internal_with_source(
                        "Agent inventory task failed.",
                        error,
                    ));
                }
            }
        }
        self.shutdown_refreshes().await;
        #[cfg(feature = "relay-client")]
        self.stop_product_relay().await;
        self.tokens.write().expect("management tokens lock").clear();
        Ok(())
    }

    pub(crate) fn install_remote_management(&self) {
        if self.node_type == talos_types::NodeType::Personal {
            self.service.nodes.set_remote_management(Arc::new(
                super::application_remote_resources::GatewayComputerManagement {
                    host: self.self_weak.clone(),
                    config: self.config.clone(),
                },
            ));
        }
    }

    /// Verify an account-owned Server directory selection without opening an Agent stream.
    /// Product requests for remote computers belong to the Talos Server API.
    pub async fn connect_computer(
        &self,
        actor: &RequestIdentity,
        computer_id: &str,
    ) -> TalosResult<()> {
        let verified = self
            .verified_actor(
                &talos_service::Actor::regular(&actor.user_id)
                    .with_access_token(actor.access_token.clone().unwrap_or_default())
                    .with_role(actor.role)
                    .with_user_type(actor.user_type),
            )
            .await?;
        if !self.account_connections_allowed(&actor.user_id) {
            return Err(account_stopped());
        }
        let token = verified
            .access_token
            .as_deref()
            .expect("Verified account token");
        let started = std::time::Instant::now();
        let node = self
            .connections_client()?
            .get_computer(token, computer_id)
            .await?;
        if node.node_id != computer_id
            || node.owner_user_id.as_deref() != Some(actor.user_id.as_str())
        {
            return Err(TalosError::authorization_denied());
        }
        self.cache_confirmed_computer(
            &talos_service::Actor::regular(&actor.user_id)
                .with_access_token(actor.access_token.clone().unwrap_or_default())
                .with_role(actor.role)
                .with_user_type(actor.user_type),
            computer_id,
            &node,
            started,
        )
        .await?;
        Ok(())
    }
}

fn account_stopped() -> TalosError {
    TalosError::new(
        ErrorCode::Unauthenticated,
        "The management account is no longer active.",
    )
}
