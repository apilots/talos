//! In-process SDK adapter for the product-managed application runtime.
//!
//! The host composes the runtime with `talos_base::run_embedded_app_server` and
//! keeps its logging guard alive. The bundled Browser MCP launches the host's
//! current executable with `--browser-mcp`; before ordinary argument parsing,
//! authentication, logging or runtime startup, the host must dispatch that
//! argument to `talos_base::run_browser_mcp` and return when it finishes.
//! This hidden stdio entrypoint negotiates MCP without an account or model and
//! leaves browser execution and authorization with the existing execution owner.
//! `EmbeddedServerClient` only adapts an already composed runtime; it cannot
//! install executable entrypoints on behalf of an embedding application.

#![recursion_limit = "1024"]

use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use bytes::Bytes;
use talos_auth::Actor;
use talos_auth::{
    CloudLoginPersistence, CloudLoginStartRequest, CloudLoginStartResponse,
    CloudLoginStatusRequest, CloudLoginStatusResponse,
};
use talos_base::TalosApplicationRuntime;
use talos_error::TalosResult;
use talos_gateway::{Gateway, TimelineSubscriptionMessage};
use talos_sdk::{GatewayClient, TimelineStreamSubscription};
use talos_types::{
    AuthLogoutRequest, AuthLogoutResponse, AuthSessionClearRequest, AuthSessionClearResponse,
    EventUnsubscribeRequest, EventUnsubscribeResponse, FileReadRequest, FileUploadRequest,
    FileUploadResponse, StartTurnRequest, StartTurnResponse, SubscribeTimelineRequest,
    UserCurrentRequest, UserCurrentResponse,
};
use tokio::sync::OnceCell;

mod account;
mod request_context;
use request_context::{
    authenticated_actor_from_access_token, prepare_embedded_start_turn, resolve_cached_actor,
};

#[derive(Default)]
struct AccountRegistry {
    closed: bool,
    accounts: Vec<Weak<account::Account>>,
}

struct EmbeddedRuntime {
    config: talos_types::TalosConfig,
    auth_service: Arc<dyn talos_auth::AuthService>,
    gateway: Arc<Gateway>,
    execution: Option<Arc<TalosApplicationRuntime>>,
    accounts: Mutex<AccountRegistry>,
}

impl EmbeddedRuntime {
    fn from_full(runtime: TalosApplicationRuntime) -> Self {
        Self {
            config: runtime.config.clone(),
            auth_service: runtime.auth_service.clone(),
            gateway: runtime.gateway.clone(),
            execution: Some(Arc::new(runtime)),
            accounts: Mutex::new(AccountRegistry::default()),
        }
    }

    fn new_account(&self, actor: Actor) -> Arc<account::Account> {
        let account = account::Account::new(actor);
        let mut registry = self.accounts.lock().expect("embedded runtime accounts");
        if registry.closed {
            account.teardown();
        } else {
            registry.accounts.retain(|item| item.strong_count() != 0);
            registry.accounts.push(Arc::downgrade(&account));
        }
        account
    }

    fn teardown_accounts(&self) {
        let accounts = {
            let mut registry = self.accounts.lock().expect("embedded runtime accounts");
            registry.closed = true;
            registry
                .accounts
                .drain(..)
                .filter_map(|item| item.upgrade())
                .collect::<Vec<_>>()
        };
        for account in accounts {
            account.teardown();
        }
    }

    fn notify_network_change(&self) {
        let accounts = {
            let mut registry = self.accounts.lock().expect("embedded runtime accounts");
            registry.accounts.retain(|item| item.strong_count() != 0);
            registry
                .accounts
                .iter()
                .filter_map(|item| item.upgrade())
                .collect::<Vec<_>>()
        };
        for account in accounts {
            account.on_network_change();
        }
    }

    fn resume_account_host(&self, actor: &Actor) {
        if self.execution.is_some() {
            self.gateway.resume_account_host(actor);
        }
    }
    async fn shutdown(&self) -> TalosResult<()> {
        match &self.execution {
            Some(runtime) => runtime.shutdown().await,
            None => Ok(()),
        }
    }
}

pub struct EmbeddedServerClient {
    remote: Option<Arc<account::Remote>>,
    account: Arc<account::Account>,
    runtime: Arc<EmbeddedRuntime>,
    shutdown_result: Arc<OnceCell<TalosResult<()>>>,
}

impl EmbeddedServerClient {
    pub fn owns_foreground_automation(&self) -> bool {
        self.account.check().is_ok() && self.remote.is_none() && self.runtime.execution.is_some()
    }

    pub async fn add_queued_message_with_receipt(
        &self,
        request: talos_types::MessageQueueAddRequest,
    ) -> TalosResult<(talos_types::MessageQueue, String)> {
        if !self.owns_foreground_automation() {
            return Err(talos_error::TalosError::authorization_denied());
        }
        self.runtime
            .gateway
            .add_queued_message_with_receipt(&self.account.actor, request)
            .await
    }

    /// A remote Computer has its own scheduler. A management client only observes.
    pub async fn advance_foreground_automation(
        &self,
        session_id: &str,
        object: &talos_types::AutomationObjectRef,
    ) -> TalosResult<()> {
        if !self.owns_foreground_automation() {
            return Ok(());
        }
        self.runtime
            .gateway
            .advance_foreground_automation(&self.account.actor, session_id, object)
            .await
    }

    /// Local status must work while a separate Server owns the execution namespace.
    pub async fn local_session_count(&self) -> TalosResult<usize> {
        self.account.check()?;
        self.runtime
            .gateway
            .local_session_count(&self.account.actor)
            .await
    }

    pub async fn from_runtime(runtime: TalosApplicationRuntime) -> TalosResult<Self> {
        let auth_enabled = runtime.config.gateway.auth;
        Self::from_runtime_with_actor(
            EmbeddedRuntime::from_full(runtime),
            if auth_enabled {
                Actor::regular("local")
            } else {
                Actor::auth_disabled()
            },
            auth_enabled,
            /*actor_overridden*/ false,
        )
        .await
    }

    /// Reuse the existing SDK/Gateway for definition-only management without an execution host.
    pub async fn from_product_runtime(
        runtime: talos_base::TalosProductRuntime,
    ) -> TalosResult<Self> {
        let auth_enabled = runtime.config.gateway.auth;
        Self::from_runtime_with_actor(
            EmbeddedRuntime {
                config: runtime.config,
                auth_service: runtime.auth_service,
                gateway: runtime.gateway,
                execution: None,
                accounts: Mutex::new(AccountRegistry::default()),
            },
            if auth_enabled {
                Actor::regular("local")
            } else {
                Actor::auth_disabled()
            },
            auth_enabled,
            false,
        )
        .await
    }

    async fn from_runtime_with_actor(
        runtime: EmbeddedRuntime,
        actor: Actor,
        auth_enabled: bool,
        actor_overridden: bool,
    ) -> TalosResult<Self> {
        let actor = if auth_enabled && !actor_overridden {
            resolve_cached_actor(&runtime).await?.unwrap_or(actor)
        } else {
            actor
        };
        if !actor.auth_disabled && actor.access_token.is_some() {
            runtime.resume_account_host(&actor);
        }
        let runtime = Arc::new(runtime);
        let account = runtime.new_account(actor);
        Ok(Self {
            remote: None,
            runtime,
            account,
            shutdown_result: Arc::new(OnceCell::new()),
        })
    }

    fn connections_client(&self) -> TalosResult<Option<talos_sdk::AppServerClient>> {
        self.account.check()?;
        let Some(token) = self.account.actor.access_token.clone() else {
            return Ok(None);
        };
        let config = self.runtime.config.reload()?;
        let ca = talos_gateway::read_trusted_ca(config.connections.trusted_ca_file.as_deref())?;
        talos_sdk::AppServerClient::connect_computer_http(
            &config.connections.base_url,
            token,
            talos_types::LOCAL_COMPUTER_ID.into(),
            ca.as_deref(),
        )
        .map(Some)
    }

    /// Revoke the old scope before awaiting logout or verifying replacement credentials.
    fn retire_account(&mut self) -> TalosResult<Actor> {
        self.account.revoke()?;
        self.remote = None;
        let unsigned = if self.runtime.config.gateway.auth {
            Actor::regular("local")
        } else {
            Actor::auth_disabled()
        };
        let previous = std::mem::replace(&mut self.account, self.runtime.new_account(unsigned));
        Ok(previous.actor.clone())
    }

    /// Select a remote product through Talos Server without copying its state
    /// into the local runtime. Embedded or this machine's registration selects local.
    pub fn select_computer(&mut self, computer_id: &str) -> TalosResult<()> {
        self.account.check()?;
        let config = self.runtime.config.reload()?;
        let local = computer_id == talos_types::LOCAL_COMPUTER_ID
            || config
                .connections
                .registration
                .as_ref()
                .is_some_and(|runner| runner.node_id == computer_id);
        if local {
            self.remote = None;
            return Ok(());
        }
        if self
            .remote
            .as_ref()
            .is_some_and(|remote| remote.computer == computer_id)
        {
            return Ok(());
        }
        let client = talos_base::connections_client::computer_client(
            &config.connections,
            &self.account.actor,
            computer_id,
        )?;
        self.remote = Some(self.account.bind(computer_id, client)?);
        Ok(())
    }

    /// Drop cached Direct LAN routes and fence active Direct streams across
    /// all remote Computer selections after a host network interface change.
    pub fn on_network_change(&self) {
        self.runtime.notify_network_change();
        talos_base::connections_client::notify_network_change();
    }

    /// Take an independent request handle with the current authenticated identity.
    /// Authenticate the owner before creating handles. Subscriptions and shutdown
    /// are shared. Recreate handles after logout or a credential change.
    pub fn request_handle(&self) -> Self {
        Self {
            remote: self.remote.clone(),
            runtime: self.runtime.clone(),
            account: self.account.clone(),
            shutdown_result: self.shutdown_result.clone(),
        }
    }
}

mod gateway;

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
