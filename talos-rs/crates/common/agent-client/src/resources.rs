use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use agent_pb as pb;
use agent_protocol::{error_pb, generated_pb_codecs as gen, node_pb, NodeAuth};
use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
use bytes::Bytes;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::{Attachment, AttachmentKind};
use talos_types::{
    AgentTreeSnapshot, FileInfo, FollowUpSubagentRequest, InterruptSubagentRequest,
    ListSubagentsRequest, SendMessageResult, SendSubagentMessageRequest, SpawnSubagentRequest,
    SubagentSnapshot, SubagentSpawnResult, WaitSubagentRequest,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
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

    pub async fn read_session_binding(
        &self,
        session_id: &str,
    ) -> TalosResult<pb::WorkerSessionBinding> {
        use pb::read_worker_session_binding_response::Result as Reply;
        if let Some(caller) = &self.caller {
            if caller
                .session
                .as_ref()
                .map(|session| session.session_id.as_str())
                != Some(session_id)
            {
                return Err(TalosError::authorization_denied());
            }
        }
        let auth = self.auth();
        let reply =
            pb::agent_session_data_rpc_client::AgentSessionDataRpcClient::new(self.channel.clone())
                .read_session_binding(rpc_request(
                    pb::ReadWorkerSessionBindingRequest {
                        auth: Some(node_pb::encode_auth(auth.clone())),
                        session_id: session_id.to_owned(),
                    },
                    Duration::from_secs(10),
                ))
                .await
                .map_err(crate::decode_rpc_status)?
                .into_inner();
        match reply.result.ok_or_else(invalid_response)? {
            Reply::Binding(binding)
                if binding.session_id == session_id
                    && binding.execution_node_id == auth.node_id =>
            {
                Ok(binding)
            }
            Reply::Binding(_) => Err(TalosError::authorization_denied()),
            Reply::Failure(error) => Err(error_pb::decode_failure(error)?),
        }
    }

    pub async fn apply_session_effect(
        &self,
        session_id: &str,
        effect: pb::apply_worker_session_effect_request::Effect,
    ) -> TalosResult<pb::apply_worker_session_effect_response::Result> {
        use pb::apply_worker_session_effect_response::Result as Reply;
        if self.caller.is_some() {
            return Err(TalosError::authorization_denied());
        }
        let reply =
            pb::agent_session_data_rpc_client::AgentSessionDataRpcClient::new(self.channel.clone())
                .apply_session_effect(rpc_request(
                    pb::ApplyWorkerSessionEffectRequest {
                        auth: Some(node_pb::encode_auth(self.auth())),
                        session_id: session_id.to_owned(),
                        effect: Some(effect),
                    },
                    Duration::from_secs(45),
                ))
                .await
                .map_err(crate::decode_rpc_status)?
                .into_inner();
        match reply.result.ok_or_else(invalid_response)? {
            Reply::Failure(error) => Err(error_pb::decode_failure(error)?),
            result => Ok(result),
        }
    }

    pub async fn stage_child_binding(
        &self,
        parent: talos_types::AgentTurnRef,
        path: &talos_types::AgentPath,
        parent_model: talos_types::ModelSelection,
        member_model: Option<talos_types::ModelSelection>,
    ) -> TalosResult<pb::WorkerSessionBinding> {
        use pb::read_worker_session_binding_response::Result as Reply;
        if self.caller.is_some() {
            return Err(TalosError::authorization_denied());
        }
        let auth = self.auth();
        let reply =
            pb::agent_session_data_rpc_client::AgentSessionDataRpcClient::new(self.channel.clone())
                .stage_child_binding(rpc_request(
                    pb::StageWorkerChildBindingRequest {
                        auth: Some(node_pb::encode_auth(auth.clone())),
                        parent: Some(agent_protocol::harness_pb::encode_turn_ref(parent)),
                        child_path: path.as_str().to_owned(),
                        parent_model: Some(agent_protocol::harness_pb::encode_model_selection(
                            parent_model,
                        )),
                        member_model: member_model
                            .map(agent_protocol::harness_pb::encode_model_selection),
                    },
                    Duration::from_secs(10),
                ))
                .await
                .map_err(crate::decode_rpc_status)?
                .into_inner();
        match reply.result.ok_or_else(invalid_response)? {
            Reply::Binding(binding) if binding.execution_node_id == auth.node_id => Ok(binding),
            Reply::Binding(_) => Err(TalosError::authorization_denied()),
            Reply::Failure(error) => Err(error_pb::decode_failure(error)?),
        }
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

    pub async fn spawn_subagent(
        &self,
        request: SpawnSubagentRequest,
    ) -> TalosResult<SubagentSpawnResult> {
        let response = pb::agent_subagent_control_rpc_client::AgentSubagentControlRpcClient::new(
            self.channel.clone(),
        )
        .spawn_subagent(rpc_request(
            pb::SpawnSubagentRequest {
                caller: self.caller.clone(),
                auth: Some(node_pb::encode_auth(self.auth())),
                params: Some(gen::encode_spawn_subagent_params_infallible(request)),
            },
            Duration::from_secs(10),
        ))
        .await
        .map_err(crate::decode_rpc_status)?
        .into_inner();
        match response.result.ok_or_else(invalid_response)? {
            pb::spawn_subagent_response::Result::Spawned(value) => {
                gen::decode_subagent_spawn_result(value)
            }
            pb::spawn_subagent_response::Result::Failure(value) => {
                Err(error_pb::decode_failure(value)?)
            }
        }
    }

    pub async fn send_subagent_message(
        &self,
        request: SendSubagentMessageRequest,
    ) -> TalosResult<SendMessageResult> {
        let response = pb::agent_subagent_control_rpc_client::AgentSubagentControlRpcClient::new(
            self.channel.clone(),
        )
        .send_subagent_message(rpc_request(
            pb::SendSubagentMessageRequest {
                caller: self.caller.clone(),
                auth: Some(node_pb::encode_auth(self.auth())),
                params: Some(gen::encode_send_subagent_message_params_infallible(request)),
            },
            Duration::from_secs(10),
        ))
        .await
        .map_err(crate::decode_rpc_status)?
        .into_inner();
        match response.result.ok_or_else(invalid_response)? {
            pb::send_subagent_message_response::Result::Sent(value) => {
                gen::decode_send_message_result(value)
            }
            pb::send_subagent_message_response::Result::Failure(value) => {
                Err(error_pb::decode_failure(value)?)
            }
        }
    }

    pub async fn wait_subagent(
        &self,
        request: WaitSubagentRequest,
    ) -> TalosResult<SubagentSnapshot> {
        let deadline =
            Duration::from_millis(request.timeout_ms).saturating_add(Duration::from_secs(10));
        let response = pb::agent_subagent_control_rpc_client::AgentSubagentControlRpcClient::new(
            self.channel.clone(),
        )
        .wait_subagent(rpc_request(
            pb::WaitSubagentRequest {
                caller: self.caller.clone(),
                auth: Some(node_pb::encode_auth(self.auth())),
                params: Some(gen::encode_wait_subagent_params_infallible(request)),
            },
            deadline,
        ))
        .await
        .map_err(crate::decode_rpc_status)?
        .into_inner();
        decode_snapshot_response(response)
    }

    pub async fn interrupt_subagent(
        &self,
        request: InterruptSubagentRequest,
    ) -> TalosResult<SubagentSnapshot> {
        let response = pb::agent_subagent_control_rpc_client::AgentSubagentControlRpcClient::new(
            self.channel.clone(),
        )
        .interrupt_subagent(rpc_request(
            pb::InterruptSubagentRequest {
                caller: self.caller.clone(),
                auth: Some(node_pb::encode_auth(self.auth())),
                params: Some(gen::encode_interrupt_subagent_params_infallible(request)),
            },
            Duration::from_secs(10),
        ))
        .await
        .map_err(crate::decode_rpc_status)?
        .into_inner();
        decode_snapshot_response(response)
    }

    pub async fn follow_up_subagent(
        &self,
        request: FollowUpSubagentRequest,
    ) -> TalosResult<SubagentSnapshot> {
        let response = pb::agent_subagent_control_rpc_client::AgentSubagentControlRpcClient::new(
            self.channel.clone(),
        )
        .follow_up_subagent(rpc_request(
            pb::FollowUpSubagentRequest {
                caller: self.caller.clone(),
                auth: Some(node_pb::encode_auth(self.auth())),
                params: Some(gen::encode_follow_up_subagent_params_infallible(request)),
            },
            Duration::from_secs(10),
        ))
        .await
        .map_err(crate::decode_rpc_status)?
        .into_inner();
        decode_snapshot_response(response)
    }

    pub async fn list_subagents(
        &self,
        request: ListSubagentsRequest,
    ) -> TalosResult<AgentTreeSnapshot> {
        let response = pb::agent_subagent_control_rpc_client::AgentSubagentControlRpcClient::new(
            self.channel.clone(),
        )
        .list_subagents(rpc_request(
            pb::ListSubagentsRequest {
                caller: self.caller.clone(),
                auth: Some(node_pb::encode_auth(self.auth())),
                params: Some(gen::encode_list_subagents_params_infallible(request)),
            },
            Duration::from_secs(10),
        ))
        .await
        .map_err(crate::decode_rpc_status)?
        .into_inner();
        match response.result.ok_or_else(invalid_response)? {
            pb::list_subagents_response::Result::Tree(value) => gen::decode_agent_tree(value),
            pb::list_subagents_response::Result::Failure(value) => {
                Err(error_pb::decode_failure(value)?)
            }
        }
    }

    pub async fn save_tool_image(&self, image: Attachment) -> TalosResult<FileInfo> {
        self.save_tool_file(image, pb::ToolFilePurpose::Image).await
    }

    pub async fn save_tool_file(
        &self,
        image: Attachment,
        purpose: pb::ToolFilePurpose,
    ) -> TalosResult<FileInfo> {
        const CHUNK_BYTES: usize = 64 * 1024;
        if purpose == pb::ToolFilePurpose::Image && image.kind != AttachmentKind::Image {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Tool image upload requires an image attachment",
            ));
        }
        let (sender, receiver) = mpsc::channel(4);
        let auth = self.auth();
        let filename = image.filename;
        let media_type = image.media_type;
        let size_bytes = image.bytes.len() as u64;
        let bytes = image.bytes;
        let caller = self.caller.clone();
        let upload = tokio::spawn(async move {
            sender
                .send(pb::SaveToolImageRequest {
                    caller: caller.clone(),
                    auth: Some(node_pb::encode_auth(auth.clone())),
                    body: Some(pb::save_tool_image_request::Body::Metadata(
                        pb::SaveToolImageMetadata {
                            purpose: purpose as i32,
                            filename,
                            media_type,
                            size_bytes,
                        },
                    )),
                })
                .await
                .map_err(|_| transport_closed())?;
            for chunk in bytes.chunks(CHUNK_BYTES) {
                sender
                    .send(pb::SaveToolImageRequest {
                        caller: caller.clone(),
                        auth: Some(node_pb::encode_auth(auth.clone())),
                        body: Some(pb::save_tool_image_request::Body::Chunk(chunk.to_vec())),
                    })
                    .await
                    .map_err(|_| transport_closed())?;
            }
            Ok::<(), TalosError>(())
        });
        let response =
            pb::agent_tool_image_rpc_client::AgentToolImageRpcClient::new(self.channel.clone())
                .save_tool_image(rpc_request(
                    ReceiverStream::new(receiver),
                    Duration::from_secs(10),
                ))
                .await
                .map_err(crate::decode_rpc_status);
        let upload = upload.await.map_err(|_| transport_closed())?;
        let response = response?.into_inner();
        upload?;
        match response.result.ok_or_else(invalid_response)? {
            pb::save_tool_image_response::Result::File(value) => gen::decode_tool_file_info(value),
            pb::save_tool_image_response::Result::Failure(value) => {
                Err(error_pb::decode_failure(value)?)
            }
        }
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

fn decode_snapshot_response(
    response: pb::SubagentSnapshotResponse,
) -> TalosResult<SubagentSnapshot> {
    match response.result.ok_or_else(invalid_response)? {
        pb::subagent_snapshot_response::Result::Snapshot(value) => {
            gen::decode_subagent_snapshot(value)
        }
        pb::subagent_snapshot_response::Result::Failure(value) => {
            Err(error_pb::decode_failure(value)?)
        }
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

fn transport_closed() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Agent Session data upload closed before completion",
    )
}

fn rpc_request<T>(body: T, timeout: Duration) -> tonic::Request<T> {
    let mut request = tonic::Request::new(body);
    request.set_timeout(timeout);
    request
}

#[path = "automation_resource.rs"]
mod automation;
