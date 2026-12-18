use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use agent_pb as pb;
use agent_protocol::{error_pb, node_pb, NodeAuth};
use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
use bytes::Bytes;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tonic::transport::{Channel, Endpoint};

use crate::AgentTlsTrust;

/// Remote implementation of the existing data ports consumed by Kernel.
#[derive(Clone)]
pub struct AgentSessionDataClient {
    channel: Channel,
    auth: Arc<RwLock<NodeAuth>>,
    caller: Option<pb::CoordinatorCallContext>,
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
            return Err(invalid_response());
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
            caller: None,
        })
    }

    /// Connect the local mock resource service used by this crate's transport tests.
    #[cfg(test)]
    pub(crate) async fn connect_loopback(
        address: std::net::SocketAddr,
        auth: NodeAuth,
    ) -> TalosResult<Self> {
        Ok(Self {
            channel: crate::tls::loopback_channel(address).await?,
            auth: Arc::new(RwLock::new(auth)),
            caller: None,
        })
    }
    /// Read the current private transport credential for invocation binding.
    /// It must not be logged, exported to callers or synchronized as metadata.
    pub fn current_auth(&self) -> NodeAuth {
        self.auth()
    }
    /// Freeze authorization and routing for this invocation. Concurrent Sessions
    /// never mutate a shared endpoint, callback scope or another invocation's auth.
    pub fn for_invocation(
        &self,
        auth: NodeAuth,
        session: &agent_protocol::AgentSessionContext,
        caller: Option<pb::CoordinatorCallContext>,
    ) -> TalosResult<Self> {
        let scope = agent_protocol::harness_pb::encode_session_context(session.clone());
        let caller = match caller {
            Some(caller) if caller.session.as_ref() == Some(&scope) => caller,
            Some(_) => {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Resource callback scope does not match Session",
                ))
            }
            None => pb::CoordinatorCallContext {
                coordinator_id: String::new(),
                session: Some(scope),
                turn_id: None,
                project_id: None,
            },
        };
        Ok(Self {
            channel: self.channel.clone(),
            auth: Arc::new(RwLock::new(auth)),
            caller: Some(caller),
        })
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

    pub async fn resolve_attachments(
        &self,
        scope: &TurnFileScope,
        file_ids: &[String],
    ) -> TalosResult<Vec<ResolvedAttachment>> {
        let mut stream =
            pb::agent_session_data_rpc_client::AgentSessionDataRpcClient::new(self.channel.clone())
                .resolve_attachments(rpc_request(
                    pb::ResolveAttachmentsRequest {
                        caller: self.caller.clone(),
                        auth: Some(node_pb::encode_auth(self.auth())),
                        params: Some(pb::ResolveAttachmentsParams {
                            project_id: scope.project_id.clone(),
                            file_ids: file_ids.to_vec(),
                        }),
                    },
                    Duration::from_secs(10),
                ))
                .await
                .map_err(crate::decode_rpc_status)?
                .into_inner();
        let mut resolved = Vec::new();
        let mut current: Option<(pb::ResolvedAttachmentMetadata, Vec<u8>)> = None;
        while let Some(response) = stream.message().await.map_err(crate::decode_rpc_status)? {
            match response.result.ok_or_else(invalid_response)? {
                pb::resolve_attachments_response::Result::Metadata(metadata) => {
                    finish_attachment(&mut resolved, current.take())?;
                    if metadata.order as usize != resolved.len()
                        || file_ids.get(resolved.len()) != Some(&metadata.file_id)
                    {
                        return Err(invalid_response());
                    }
                    current = Some((metadata, Vec::new()));
                }
                pb::resolve_attachments_response::Result::Chunk(chunk) => {
                    let (metadata, bytes) = current.as_mut().ok_or_else(invalid_response)?;
                    if metadata.order != chunk.order
                        || chunk.data.len() > 64 * 1024
                        || bytes.len().saturating_add(chunk.data.len()) as u64 > metadata.size_bytes
                    {
                        return Err(invalid_response());
                    }
                    bytes.extend_from_slice(&chunk.data);
                }
                pb::resolve_attachments_response::Result::Completed(_) => {
                    finish_attachment(&mut resolved, current.take())?;
                    if resolved.len() != file_ids.len() {
                        return Err(invalid_response());
                    }
                    return Ok(resolved);
                }
                pb::resolve_attachments_response::Result::Failure(failure) => {
                    return Err(error_pb::decode_failure(failure)?);
                }
            }
        }
        Err(invalid_response())
    }
}

impl AttachmentReader for AgentSessionDataClient {
    fn read<'a>(
        &'a self,
        scope: &'a TurnFileScope,
        file_ids: &'a [String],
    ) -> Pin<Box<dyn Future<Output = TalosResult<Vec<ResolvedAttachment>>> + Send + 'a>> {
        Box::pin(self.resolve_attachments(scope, file_ids))
    }
}

fn finish_attachment(
    resolved: &mut Vec<ResolvedAttachment>,
    current: Option<(pb::ResolvedAttachmentMetadata, Vec<u8>)>,
) -> TalosResult<()> {
    if let Some((metadata, bytes)) = current {
        if metadata.size_bytes != bytes.len() as u64 {
            return Err(invalid_response());
        }
        resolved.push(ResolvedAttachment {
            file_id: metadata.file_id,
            filename: metadata.filename,
            media_type: metadata.media_type,
            size_bytes: metadata.size_bytes,
            bytes: Bytes::from(bytes),
        });
    }
    Ok(())
}

fn invalid_response() -> TalosError {
    TalosError::internal("Agent Session data RPC response is malformed")
}

fn rpc_request<T>(body: T, timeout: Duration) -> tonic::Request<T> {
    let mut request = tonic::Request::new(body);
    request.set_timeout(timeout);
    request
}

#[path = "automation_resource.rs"]
mod automation;
