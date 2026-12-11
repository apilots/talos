//! Worktree stream transport; unary environment operations remain in the parent port.
use super::*;

impl AgentEnvironmentClient {
    pub(super) fn worktree_updates(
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
                context: Some(wire::encode_context(context)),
                params: Some(worktree_wire::encode_worktree_request(request)?),
            };
            let updates: futures_util::stream::BoxStream<
                'static,
                TalosResult<pb::WorktreeOperationResponse>,
            > = match &self.transport {
                HarnessTransport::Direct(channel) => {
                    let response =
                        pb::worker_environment_rpc_client::WorkerEnvironmentRpcClient::new(
                            channel.clone(),
                        )
                        .worktree_operation(Request::new(request))
                        .await
                        .map_err(crate::decode_rpc_status)?;
                    Box::pin(
                        response
                            .into_inner()
                            .map(|update| update.map_err(crate::decode_rpc_status)),
                    )
                }
                HarnessTransport::Outbound(connection) => {
                    let stream = connection
                        .invoke(
                            tokio_stream::once(pb::worker_rpc_call::Request::WorktreeOperation(
                                Box::new(request),
                            )),
                            120_000,
                            RequestMode::Streaming,
                        )
                        .await
                        .map_err(crate::decode_rpc_status)?;
                    Box::pin(stream.stream.map(|reply| {
                        match reply.map_err(crate::decode_rpc_status)? {
                            pb::worker_rpc_result::Response::WorktreeOperation(update) => {
                                Ok(*update)
                            }
                            _ => Err(wire::invalid()),
                        }
                    }))
                }
            };
            Ok(Box::pin(
                updates.map(|update| update.and_then(worktree_wire::decode_worktree_update)),
            ) as futures_util::stream::BoxStream<'static, _>)
        })
    }
}
