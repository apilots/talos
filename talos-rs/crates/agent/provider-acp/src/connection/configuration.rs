use std::future::Future;
use std::path::Path;

use agent_client_protocol::v2::schema;
use agent_client_protocol::{Agent, Error};
use talos_agent::AgentResult;
use talos_types::AgentAuthenticationState;
use tokio::sync::oneshot;

use super::{await_ready, Handle, NativeSession, Peer, Session};

type Options = Vec<schema::SessionConfigOption>;

pub(crate) enum OptionDiscovery<F> {
    Ready(Options),
    Probe(F),
}

impl Handle {
    pub(crate) async fn authentication(&self) -> Result<Option<AgentAuthenticationState>, Error> {
        macro_rules! state {
            ($value:expr, $ns:ident) => {
                match $value {
                    $ns::AuthState::Authenticated => AgentAuthenticationState::Authenticated,
                    $ns::AuthState::Unauthenticated => AgentAuthenticationState::Unauthenticated,
                    $ns::AuthState::NotRequired => AgentAuthenticationState::NotRequired,
                    _ => AgentAuthenticationState::Unknown,
                }
            };
        }
        match &self.peer {
            Peer::V1(peer) if peer.capabilities.auth.status.is_some() => {
                use agent_client_protocol::v1::schema as api;
                let response = peer
                    .connection
                    .send_request(api::AuthStatusRequest::new())
                    .block_task()
                    .await?;
                Ok(Some(state!(response.state, api)))
            }
            Peer::V2(connection, init)
                if init
                    .capabilities
                    .auth
                    .as_ref()
                    .is_some_and(|a| a.status.is_some()) =>
            {
                let response = connection
                    .send_request_to(Agent, schema::AuthStatusRequest::new())
                    .block_task()
                    .await?;
                Ok(Some(state!(response.state, schema)))
            }
            _ => Ok(None),
        }
    }

    pub(crate) async fn quota(&self) -> Result<Option<Vec<schema::QuotaPool>>, Error> {
        match &self.peer {
            Peer::V2(connection, init) if init.capabilities.quota.is_some() => {
                let response = connection
                    .send_request_to(Agent, schema::QuotaStatusRequest::new())
                    .block_task()
                    .await?;
                Ok(Some(response.pools))
            }
            _ => Ok(None),
        }
    }

    pub(crate) async fn discover_options<'a>(
        &'a self,
        cwd: &'a Path,
    ) -> AgentResult<OptionDiscovery<impl Future<Output = AgentResult<Options>> + 'a>> {
        let options = match &self.peer {
            Peer::V1(peer) if peer.capabilities.session_capabilities.options.is_some() => {
                peer.discover(cwd).await?
            }
            Peer::V1(peer) if peer.can_close() => {
                return Ok(OptionDiscovery::Probe(peer.probe(cwd)))
            }
            Peer::V2(connection, init)
                if init
                    .capabilities
                    .session
                    .as_ref()
                    .is_some_and(|s| s.options.is_some()) =>
            {
                connection
                    .send_request_to(Agent, schema::SessionOptionsRequest::new(cwd.to_owned()))
                    .block_task()
                    .await
                    .map_err(crate::sdk_error)?
                    .config_options
            }
            _ => Vec::new(),
        };
        Ok(OptionDiscovery::Ready(options))
    }
}

impl Session {
    // Probe callers need the reply itself, not a change to any live snapshot.
    pub(crate) async fn set_config_option(
        &self,
        request: schema::SetSessionConfigOptionRequest,
    ) -> AgentResult<Options> {
        self.write_option(request, std::convert::identity).await
    }

    async fn write_option<T: Send + 'static>(
        &self,
        request: schema::SetSessionConfigOptionRequest,
        receive: impl FnOnce(Options) -> T + Send + 'static,
    ) -> AgentResult<T> {
        let (tx, ready) = oneshot::channel();
        let callback = async move |result: Result<Options, Error>| {
            let _ = tx.send(result.map(receive));
            Ok(())
        };
        match &self.0 {
            super::SessionBackend::V1(session) => session
                .set_option(request)
                .map_err(crate::sdk_error)?
                .on_receiving_result(callback),
            super::SessionBackend::V2(session) => session
                .connection()
                .send_request_to(Agent, request)
                .map(|response| Ok(response.config_options))
                .on_receiving_result(callback),
        }
        .map_err(crate::sdk_error)?;
        await_ready(ready).await
    }
}

impl NativeSession {
    pub(crate) async fn update_config_option(
        &self,
        request: schema::SetSessionConfigOptionRequest,
    ) -> AgentResult<()> {
        // Publish in wire order, even if the waiter was dropped. Capture this
        // attachment, not a route lookup that could resolve to a new session.
        let snapshot = self.config_options.clone();
        self.session
            .write_option(request, move |options| *snapshot.lock().unwrap() = options)
            .await
    }
}
