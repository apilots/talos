//! One environment SDK hides direct gRPC and reverse Connect behind the domain port.
use crate::{harness_transport::HarnessTransport, AgentExecutionConnection, AgentTlsTrust};
use agent_pb as pb;
use agent_protocol::{
    environment_pb as wire, error_pb, node_pb, AgentFuture, NodeAuth, WorkerEnvironment,
    WorkerEnvironmentContext,
};
use futures_util::StreamExt;
use std::{path::PathBuf, sync::Arc, time::Duration};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;
use tonic::{transport::Endpoint, Request};
#[derive(Clone)]
pub struct AgentEnvironmentClient {
    transport: HarnessTransport,
    auth: NodeAuth,
    closed: tokio_util::sync::CancellationToken,
}
mod history;
mod registration;

impl AgentEnvironmentClient {
    pub async fn connect(
        endpoint: &str,
        trust: AgentTlsTrust,
        auth: NodeAuth,
    ) -> TalosResult<Self> {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        if !endpoint.starts_with("https://") || auth.node_id.is_empty() || auth.token.is_empty() {
            return Err(wire::invalid());
        }
        let channel = Endpoint::from_shared(endpoint.to_owned())
            .map_err(|error| {
                TalosError::from_source(
                    ErrorCode::InvalidRequest,
                    "Worker endpoint is invalid",
                    error,
                )
            })?
            .connect_timeout(Duration::from_secs(10))
            .tls_config(trust.into_config())
            .map_err(|error| {
                TalosError::internal_with_source(
                    "Worker TLS configuration failed; technical details were withheld.",
                    error,
                )
            })?
            .connect()
            .await
            .map_err(|error| {
                TalosError::from_source(
                    ErrorCode::ServiceUnavailable,
                    "Worker RPC is unavailable",
                    error,
                )
            })?;
        Ok(Self {
            transport: HarnessTransport::Direct(channel),
            auth,
            closed: tokio_util::sync::CancellationToken::new(),
        })
    }
    pub fn from_connection(connection: Arc<AgentExecutionConnection>, auth: NodeAuth) -> Self {
        Self {
            transport: HarnessTransport::Outbound(connection),
            auth,
            closed: tokio_util::sync::CancellationToken::new(),
        }
    }
    /// Construct an Agent route on this exact connection and authenticated lease.
    pub fn harness(&self, agent_id: String) -> crate::RemoteAgentClient {
        crate::RemoteAgentClient::on_transport(self.transport.clone(), agent_id, self.auth.clone())
    }

    /// Withdraw this published transport and interrupt its active relays.
    pub fn close(&self) {
        self.closed.cancel();
        if let HarnessTransport::Outbound(connection) = &self.transport {
            connection.close();
        }
    }
    /// A closed publication cannot be reused after lease revocation.
    pub fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
            || matches!(&self.transport, HarnessTransport::Outbound(connection) if connection.is_closed())
    }
    /// Wait for publication withdrawal or an outbound connection failure.
    pub async fn ended(&self) {
        tokio::select! {
            _ = self.closed.cancelled() => {}
            _ = async {
        match &self.transport {
            HarnessTransport::Outbound(connection) => connection.ended().await,
            HarnessTransport::Direct(_) => futures_util::future::pending().await,
        }
            } => {}
        }
    }

    async fn submit_talos(
        &self,
        context: WorkerEnvironmentContext,
        payload: pb::talos_request::Payload,
    ) -> TalosResult<pb::talos_response::Result> {
        if self.is_closed() {
            return Err(crate::connection_writer::closed());
        }
        let mut request = Request::new(pb::TalosRequest {
            header: Some(pb::RequestHeader {
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                environment: Some(context),
            }),
            payload: Some(payload),
        });
        if let Some(timeout) = agent_protocol::submit_request_timeout(request.get_ref()) {
            request.set_timeout(timeout);
        }
        let response = self
            .transport
            .submit_request(request)
            .await
            .map_err(crate::decode_rpc_status)?
            .into_inner();
        match response.result.ok_or_else(wire::invalid)? {
            pb::talos_response::Result::Failure(failure) => {
                Err(error_pb::decode_failure(*failure)?)
            }
            other => Ok(other),
        }
    }
}
#[macro_use]
mod macros;

impl WorkerEnvironment for AgentEnvironmentClient {
    fn read_session_events(
        &self,
        params: agent_protocol::AgentSessionEventsParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentSessionEventsResult>> {
        self.history_events(params)
    }
    fn read_execution_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, TalosResult<agent_protocol::AgentExecutionPayloadResult>> {
        self.history_payload(params)
    }
    fn read_session_execution_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> AgentFuture<'_, TalosResult<Option<agent_protocol::SessionExecutionState>>> {
        self.history_state(session)
    }
    agent_protocol::for_each_standard_environment_rpc!(environment_method);
    agent_protocol::for_each_submit_rpc!(submit_methods);
    fn workspace_info(
        &self,
        context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<WorkspaceInfoResponse>> {
        Box::pin(async move {
            invoke!(
                self,
                get_workspace_info,
                pb::GetWorkspaceInfoRequest {
                    auth: Some(node_pb::encode_auth(self.auth.clone())),
                    context: Some(context),
                    params: Some(pb::WorkspaceInfoParams {})
                },
                get_workspace_info_response,
                Info,
                decode_workspace,
                unboxed
            )
        })
    }
    fn list_models(
        &self,
        context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<ModelListResponse>> {
        Box::pin(async move {
            invoke!(
                self,
                list_worker_models,
                pb::ListWorkerModelsRequest {
                    auth: Some(node_pb::encode_auth(self.auth.clone())),
                    context: Some(context),
                    params: Some(pb::ModelListParams {})
                },
                list_worker_models_response,
                Catalog,
                decode_catalog,
                unboxed
            )
        })
    }
    fn project_status(
        &self,
        context: WorkerEnvironmentContext,
        params: PathBuf,
    ) -> AgentFuture<'_, TalosResult<ProjectStatus>> {
        Box::pin(async move {
            invoke!(
                self,
                get_project_status,
                pb::GetProjectStatusRequest {
                    auth: Some(node_pb::encode_auth(self.auth.clone())),
                    context: Some(context),
                    params: Some(pb::ProjectDirectoryParams {
                        directory: wire::path(params)?
                    })
                },
                get_project_status_response,
                Status,
                decode_status,
                unboxed
            )
        })
    }
    fn worktree(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::WorktreeRequest,
    ) -> AgentFuture<
        '_,
        TalosResult<
            futures_util::stream::BoxStream<'static, TalosResult<talos_types::WorktreeUpdate>>,
        >,
    > {
        Box::pin(async move {
            use agent_protocol::environment_worktree_operation_pb as worktree_wire;
            let request = pb::WorktreeOperationRequest {
                auth: Some(node_pb::encode_auth(self.auth.clone())),
                context: Some(context),
                params: Some(worktree_wire::encode_worktree_request(request)?),
            };
            let updates = self
                .transport
                .worktree_operation(Request::new(request))
                .await
                .map_err(crate::decode_rpc_status)?
                .into_inner();
            Ok(Box::pin(updates.stream.map(|update| {
                update
                    .map_err(crate::decode_rpc_status)
                    .and_then(worktree_wire::decode_worktree_update)
            }))
                as futures_util::stream::BoxStream<'static, _>)
        })
    }

    fn git_checkout(
        &self,
        context: WorkerEnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, TalosResult<talos_types::GitCheckoutResponse>> {
        Box::pin(async move {
            invoke!(
                self,
                git_checkout,
                pb::GitCheckoutRequest {
                    auth: Some(node_pb::encode_auth(self.auth.clone())),
                    context: Some(context),
                    directory: wire::path(directory)?,
                },
                git_checkout_response,
                CheckoutResult,
                decode_git_checkout_result,
                unboxed
            )
        })
    }

    fn validate_project_directory(
        &self,
        context: WorkerEnvironmentContext,
        params: PathBuf,
    ) -> AgentFuture<'_, TalosResult<PathBuf>> {
        Box::pin(async move {
            invoke!(
                self,
                validate_project_directory,
                pb::ValidateProjectDirectoryRequest {
                    auth: Some(node_pb::encode_auth(self.auth.clone())),
                    context: Some(context),
                    params: Some(pb::ProjectDirectoryParams {
                        directory: wire::path(params)?
                    })
                },
                validate_project_directory_response,
                Directory,
                decode_validated,
                unboxed
            )
        })
    }
}
