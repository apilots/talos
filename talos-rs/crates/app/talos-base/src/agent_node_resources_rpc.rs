//! Authorized control-plane resources consumed through existing Worker ports.

#[cfg(feature = "server")]
use std::pin::Pin;
use std::sync::Arc;

#[cfg(feature = "server")]
use agent_pb as pb;
#[cfg(feature = "server")]
use agent_protocol::{generated_pb_codecs as gen, node_pb, resources_pb};
#[cfg(feature = "server")]
use agent_protocol::{AttachmentReader, TurnFileScope};
#[cfg(feature = "server")]
use futures_util::Stream;

use talos_error::{ErrorCode, TalosError, TalosResult};
#[cfg(feature = "server")]
use talos_llm_provider::{Attachment, AttachmentKind};
#[cfg(feature = "server")]
use talos_service::AgentNodeService;
use talos_store::session::{SessionRecord, SessionStore};
#[cfg(feature = "server")]
use talos_tools::{AgentControl, ToolImageStore};
#[cfg(feature = "server")]
use tonic::{Request, Response, Status};

#[cfg(feature = "server")]
use crate::agent_node_rpc::failure;
#[path = "agent_resource_authorization.rs"]
mod authorization;
#[cfg(feature = "server")]
#[path = "agent_resource_automation.rs"]
mod automation;
#[cfg(feature = "server")]
#[path = "agent_resource_images.rs"]
mod images;
#[cfg(feature = "server")]
#[path = "agent_resource_subagents.rs"]
mod subagents;
#[cfg(feature = "server")]
pub use automation::NodeAutomationControlRpc;
#[cfg(feature = "server")]
pub use images::NodeToolImageRpc;
#[cfg(feature = "server")]
pub use subagents::NodeSubagentControlRpc;

#[cfg(feature = "server")]
#[path = "agent_resource_session_effects.rs"]
mod worker_effects;

#[cfg(feature = "server")]
fn execution_metadata_unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Session metadata admission is unavailable.",
    )
}

/// Serves the control-plane-owned dependencies used by a remote Kernel. The
/// node lease is checked against the persisted Session before any owner runs.
#[derive(Clone)]
pub struct NodeSessionDataRpc {
    #[cfg(feature = "server")]
    nodes: Option<AgentNodeService>,
    sessions: Arc<dyn SessionStore>,
    #[cfg(feature = "server")]
    attachments: Arc<dyn AttachmentReader>,
    #[cfg(feature = "server")]
    execution_metadata: Option<Arc<talos_service::TalosService>>,
}

impl NodeSessionDataRpc {
    pub(crate) fn local(
        sessions: Arc<dyn SessionStore>,
        _attachments: Arc<dyn agent_protocol::AttachmentReader>,
    ) -> Self {
        Self {
            #[cfg(feature = "server")]
            nodes: None,
            sessions,
            #[cfg(feature = "server")]
            attachments: _attachments,
            #[cfg(feature = "server")]
            execution_metadata: None,
        }
    }

    #[cfg(feature = "server")]
    pub fn new(
        nodes: AgentNodeService,
        sessions: Arc<dyn SessionStore>,
        attachments: Arc<dyn AttachmentReader>,
    ) -> Self {
        Self {
            nodes: Some(nodes),
            sessions,
            attachments,
            execution_metadata: None,
        }
    }

    #[cfg(feature = "server")]
    pub(crate) fn with_execution_metadata(
        mut self,
        service: Arc<talos_service::TalosService>,
    ) -> Self {
        self.execution_metadata = Some(service);
        self
    }
}

#[cfg(feature = "server")]
type AttachmentStream =
    Pin<Box<dyn Stream<Item = Result<pb::ResolveAttachmentsResponse, Status>> + Send>>;

#[cfg(feature = "server")]
#[tonic::async_trait]
impl pb::agent_session_data_rpc_server::AgentSessionDataRpc for NodeSessionDataRpc {
    type ResolveAttachmentsStream = AttachmentStream;

    async fn read_session_binding(
        &self,
        request: Request<pb::ReadWorkerSessionBindingRequest>,
    ) -> Result<Response<pb::ReadWorkerSessionBindingResponse>, Status> {
        let request = request.into_inner();
        let result = self.authorize(request.auth, &request.session_id).await;
        Ok(Response::new(session_binding_response(result)))
    }

    async fn apply_session_effect(
        &self,
        request: Request<pb::ApplyWorkerSessionEffectRequest>,
    ) -> Result<Response<pb::ApplyWorkerSessionEffectResponse>, Status> {
        use pb::apply_worker_session_effect_response::Result as Reply;
        let request = request.into_inner();
        let result = async {
            let record = self.authorize(request.auth, &request.session_id).await?;
            let owner = self
                .execution_metadata
                .as_ref()
                .ok_or_else(execution_metadata_unavailable)?;
            let operation = worker_effects::decode(&request.session_id, request.effect)?;
            worker_effects::encode(owner.apply_worker_session_effect(record, operation).await?)
        }
        .await;
        Ok(Response::new(pb::ApplyWorkerSessionEffectResponse {
            result: Some(result.unwrap_or_else(|error| Reply::Failure(failure(error)))),
        }))
    }

    async fn stage_child_binding(
        &self,
        request: Request<pb::StageWorkerChildBindingRequest>,
    ) -> Result<Response<pb::ReadWorkerSessionBindingResponse>, Status> {
        let request = request.into_inner();
        let result = async {
            let turn = agent_protocol::harness_pb::decode_turn_ref(request.parent)?;
            let parent = self.authorize(request.auth, &turn.session_id).await?;
            let owner = self
                .execution_metadata
                .as_ref()
                .ok_or_else(execution_metadata_unavailable)?;
            owner
                .stage_worker_child_binding(
                    parent,
                    turn,
                    request.child_path.parse()?,
                    agent_protocol::harness_pb::decode_model_selection(request.parent_model)?,
                    request
                        .member_model
                        .map(|model| {
                            agent_protocol::harness_pb::decode_model_selection(Some(model))
                        })
                        .transpose()?,
                )
                .await
        }
        .await;
        Ok(Response::new(session_binding_response(result)))
    }

    async fn resolve_attachments(
        &self,
        request: Request<pb::ResolveAttachmentsRequest>,
    ) -> Result<Response<Self::ResolveAttachmentsStream>, Status> {
        const CHUNK_BYTES: usize = 64 * 1024;
        let result = async {
            let request = request.into_inner();
            let params = request.params.ok_or_else(invalid_resource_request)?;
            let auth = node_pb::decode_auth(request.auth)?;
            let owner_user_id = self.authorize_owner(&auth).await?;
            if let Some(caller) = request.caller {
                let scope = caller
                    .session
                    .as_ref()
                    .ok_or_else(invalid_resource_request)?;
                let session = self
                    .authorize(Some(node_pb::encode_auth(auth)), &scope.session_id)
                    .await?;
                if caller.project_id != params.project_id || session.project_id != params.project_id
                {
                    return Err(TalosError::authorization_denied());
                }
            }
            self.attachments
                .read(
                    &TurnFileScope {
                        owner_user_id,
                        project_id: params.project_id,
                    },
                    &params.file_ids,
                )
                .await
        }
        .await;
        let mut responses = Vec::new();
        match result {
            Ok(attachments) => {
                for (order, attachment) in attachments.into_iter().enumerate() {
                    let order = order as u32;
                    responses.push(pb::ResolveAttachmentsResponse {
                        result: Some(pb::resolve_attachments_response::Result::Metadata(
                            pb::ResolvedAttachmentMetadata {
                                order,
                                file_id: attachment.file_id,
                                filename: attachment.filename,
                                media_type: attachment.media_type,
                                size_bytes: attachment.size_bytes,
                            },
                        )),
                    });
                    responses.extend(attachment.bytes.chunks(CHUNK_BYTES).map(|chunk| {
                        pb::ResolveAttachmentsResponse {
                            result: Some(pb::resolve_attachments_response::Result::Chunk(
                                pb::ResolvedAttachmentChunk {
                                    order,
                                    data: chunk.to_vec(),
                                },
                            )),
                        }
                    }));
                }
                responses.push(pb::ResolveAttachmentsResponse {
                    result: Some(pb::resolve_attachments_response::Result::Completed(
                        pb::Empty {},
                    )),
                });
            }
            Err(error) => responses.push(pb::ResolveAttachmentsResponse {
                result: Some(pb::resolve_attachments_response::Result::Failure(failure(
                    error,
                ))),
            }),
        }
        Ok(Response::new(Box::pin(futures_util::stream::iter(
            responses.into_iter().map(Ok),
        ))))
    }
}

#[cfg(feature = "server")]
fn invalid_resource_request() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Agent Session data RPC request is invalid",
    )
}

#[cfg(feature = "server")]
fn resource_status() -> Status {
    agent_protocol::error_pb::encode_status(&TalosError::new(
        ErrorCode::InvalidRequest,
        "Resource RPC carrier is invalid",
    ))
}

#[cfg(test)]
#[path = "agent_resource_tests.rs"]
pub(crate) mod tests;

#[cfg(feature = "server")]
fn session_binding_response(
    result: TalosResult<SessionRecord>,
) -> pb::ReadWorkerSessionBindingResponse {
    use pb::read_worker_session_binding_response::Result as Reply;
    pb::ReadWorkerSessionBindingResponse {
        result: Some(match result.and_then(encode_session_binding) {
            Ok(binding) => Reply::Binding(binding),
            Err(error) => Reply::Failure(failure(error)),
        }),
    }
}

#[cfg(feature = "server")]
fn encode_session_binding(record: SessionRecord) -> TalosResult<pb::WorkerSessionBinding> {
    let tree_root_session_id = match record.tree_identity {
        talos_types::SessionTreeIdentity::Subagent {
            tree_root_session_id,
            ..
        } => Some(tree_root_session_id),
        _ => None,
    };
    let current_directory = record
        .current_directory
        .map(|path| {
            path.into_os_string()
                .into_string()
                .map_err(|_| invalid_resource_request())
        })
        .transpose()?;
    Ok(pb::WorkerSessionBinding {
        session_id: record.id,
        user_id: record.user_id,
        agent_id: record.agent_id,
        execution_node_id: record.execution_node_id,
        workspace_id: record.workspace_id,
        model_selection: record
            .conf
            .model_selection
            .map(agent_protocol::harness_pb::encode_model_selection),
        permission_mode: record
            .conf
            .user_permission_mode
            .map(gen::encode_permission_mode),
        current_directory,
        total_tokens: record.usage.tokens.total_tokens,
        latest_turn_seq: record.latest_turn_seq,
        tree_root_session_id,
    })
}
