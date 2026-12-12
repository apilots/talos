//! Shared ACP V2 SDK-backed Talos Agent Provider.

mod binding;
mod configuration;
mod connection;
mod input;
mod interaction;
mod output;
mod session;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::AcpAgentConfig;
use agent_protocol::AttachmentReader;
use talos_agent::{
    AgentCapabilities, AgentOperationControl, AgentProvider, AgentResult, AgentSessionContext,
    AgentUserActionKind, AgentUserContentKind,
};
use talos_error::{ErrorCode, TalosError};
use talos_memory::UserWorkspaceMemoryReader;
use tokio::sync::Mutex;

pub use session::AcpSession;

/// Ordinary launch configuration and authorized Worker collaborators.
/// ACP SDK objects remain private to this library.
pub struct AcpProviderParams {
    pub provider_id: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub state_root: PathBuf,
    pub attachment_reader: Option<Arc<dyn AttachmentReader>>,
    pub memory_reader: Arc<dyn UserWorkspaceMemoryReader>,
}

/// Shared ACP V2 implementation used by external Agent launch profiles.
#[derive(Clone)]
pub struct AcpProvider {
    inner: Arc<ProviderInner>,
}

struct ProviderInner {
    provider_id: String,
    launch: AcpAgentConfig,
    state_root: PathBuf,
    attachment_reader: Option<Arc<dyn AttachmentReader>>,
    memory_reader: Arc<dyn UserWorkspaceMemoryReader>,
    capabilities: AgentCapabilities,
    connection: Mutex<Option<connection::Connection>>,
}

impl AcpProvider {
    /// Prepare an instance without starting a process or reading native history.
    pub fn new(params: AcpProviderParams) -> AgentResult<Self> {
        if params.provider_id.trim().is_empty() || params.command.as_os_str().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP Provider identity and command must not be empty",
            ));
        }
        if !params.state_root.is_absolute() {
            return Err(TalosError::new(
                ErrorCode::InvalidPath,
                "ACP Provider state directory must be absolute",
            ));
        }
        Ok(Self {
            inner: Arc::new(ProviderInner {
                provider_id: params.provider_id,
                launch: AcpAgentConfig::new(params.command)
                    .args(params.args)
                    .envs(params.env),
                state_root: params.state_root,
                attachment_reader: params.attachment_reader,
                memory_reader: params.memory_reader,
                capabilities: AgentCapabilities {
                    rich_input: vec![AgentUserContentKind::File, AgentUserContentKind::Audio],
                    dynamic_input: true,
                    user_actions: vec![AgentUserActionKind::ExternalPermission],
                    ..AgentCapabilities::default()
                },
                connection: Mutex::new(None),
            }),
        })
    }
}

impl AgentProvider for AcpProvider {
    type Session = AcpSession;

    fn capabilities(&self) -> &AgentCapabilities {
        &self.inner.capabilities
    }

    async fn start(&self, control: AgentOperationControl) -> AgentResult<()> {
        let mut connection = self.inner.connection.lock().await;
        if connection.is_none() {
            *connection =
                Some(connection::Connection::start(self.inner.launch.clone(), control).await?);
        }
        Ok(())
    }

    async fn session(
        &self,
        context: AgentSessionContext,
        control: AgentOperationControl,
    ) -> AgentResult<Self::Session> {
        let connection = self.inner.connection.lock().await;
        let connection = connection.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ProviderUnavailable,
                "ACP Provider has not started",
            )
        })?;
        Ok(AcpSession::new(
            context,
            control,
            connection.handle(),
            self.inner.clone(),
        ))
    }

    async fn shutdown(&self, _control: AgentOperationControl) -> AgentResult<()> {
        let connection = self.inner.connection.lock().await.take();
        if let Some(connection) = connection {
            connection.shutdown().await?;
        }
        Ok(())
    }
}

fn sdk_error(error: agent_client_protocol::Error) -> TalosError {
    use agent_client_protocol::ErrorCode as AcpError;
    let code = match error.code {
        AcpError::REQUEST_CANCELLED => ErrorCode::Cancelled,
        AcpError::AUTH_REQUIRED => ErrorCode::Unauthenticated,
        AcpError::RESOURCE_NOT_FOUND => ErrorCode::ResourceNotFound,
        AcpError::INVALID_REQUEST | AcpError::INVALID_PARAMS | AcpError::METHOD_NOT_FOUND => {
            ErrorCode::InvalidRequest
        }
        _ => ErrorCode::ProviderUnavailable,
    };
    TalosError::from_source(code, format!("ACP Agent operation failed: {error}"), error)
}

fn cancelled() -> TalosError {
    TalosError::new(ErrorCode::Cancelled, "ACP Agent operation was cancelled")
}
