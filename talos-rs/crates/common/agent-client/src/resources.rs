use std::sync::{Arc, RwLock};
use std::time::Duration;

use agent_protocol::NodeAuth;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tonic::transport::{Channel, Endpoint};

use crate::AgentTlsTrust;

/// Desktop media transport using the current Worker lease.
#[derive(Clone)]
pub struct AgentSessionDataClient {
    channel: Channel,
    auth: Arc<RwLock<NodeAuth>>,
}

impl AgentSessionDataClient {
    pub async fn open_desktop_media(
        &self,
        request: talos_types::WorkerDesktopOpen,
    ) -> TalosResult<agent_protocol::DesktopTransport> {
        crate::desktop::worker(self.channel.clone(), self.current_auth(), request).await
    }
    pub async fn connect(
        endpoint: &str,
        trust: AgentTlsTrust,
        auth: NodeAuth,
    ) -> TalosResult<Self> {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        if !endpoint.starts_with("https://") || auth.node_id.is_empty() || auth.token.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid Worker endpoint or credentials",
            ));
        }
        let endpoint = Endpoint::from_shared(endpoint.to_owned())
            .map_err(|error| {
                TalosError::from_source(
                    ErrorCode::InvalidRequest,
                    "Agent Session data endpoint is invalid",
                    error,
                )
            })?
            .connect_timeout(Duration::from_secs(10))
            .tls_config(trust.into_config())
            .map_err(|error| {
                TalosError::from_source(
                    ErrorCode::InvalidRequest,
                    "Agent Session data TLS trust is invalid",
                    error,
                )
            })?;
        Ok(Self {
            channel: endpoint.connect_lazy(),
            auth: Arc::new(RwLock::new(auth)),
        })
    }

    /// Read the current private transport credential for invocation binding.
    /// It must not be logged, exported to callers or synchronized as metadata.
    pub fn current_auth(&self) -> NodeAuth {
        self.auth()
    }
    pub fn update_auth(&self, auth: NodeAuth) -> TalosResult<()> {
        if auth.node_id.is_empty() || auth.token.is_empty() || auth.node_id != self.auth().node_id {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Agent Session data lease does not match node",
            ));
        }
        *self
            .auth
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = auth;
        Ok(())
    }

    fn auth(&self) -> NodeAuth {
        self.auth
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}
